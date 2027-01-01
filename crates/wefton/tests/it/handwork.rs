//! The next seat starts from the half work.
//!
//! Through the installed command with the fake vendor (`wefton-fake-acp`
//! as community runtimes, like `real_iso_redteam`): a worker fails at its
//! end with changed files, with a commit, or with both; the notice names
//! what is there, `wait` surfaces it at once, `message retry` prints the
//! one way on, and `task hand-over` to another vendor's seat starts the
//! new seat's branch and worktree at the carried commit. Kill variants
//! kill the turn between its commit and its report, and the hand-over
//! between each two steps; a re-run, or the next start, finishes it.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]

use super::acp_g15_e2e_fake_acceptance::{SEAT_LEADER, seat_leader};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_33333333333333333333333333333333";
const ACTOR: &str = "human:handwork";
const DEMO: &str = include_str!("fixtures/acp_demo.json");
const TURN_MS: u64 = 120_000;

fn digest_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(key, value)| (key.to_owned(), value)).into())
}

fn put<const N: usize>(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: [(&str, JsonValue); N],
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields.map(|(key, value)| (key.to_owned(), value)).into(),
            },
        )
        .unwrap();
}

fn compose(root: &Path) -> wefton_cli::compose::ServiceSet {
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|error| panic!("compose failed: {:?}", error.cause))
}

fn close(services: &mut wefton_cli::compose::ServiceSet) {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    wefton_cli::compose::close_service_set(
        services,
        &PlatformDeadline {
            operation_id: "close-fixture".into(),
            phase: "close".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    )
    .unwrap();
}

fn seed_project_state(root: &Path, workspace: &Path, timeouts: JsonValue) {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    // No Bubblewrap probe here on purpose: the non-iso hand-over tests
    // below never start a vendor, they only drive the control plane, so
    // they run on hosts without a sandbox. The real_iso_ chains, which
    // do run vendors, go to a sandbox host by their name.
    let sandbox = object([
        ("runtime", text("bubblewrap")),
        ("executable", text("/usr/bin/bwrap")),
        ("image", text("name:tag")),
        ("network", text("none")),
    ]);
    put(
        state.store(),
        "projects",
        PROJECT,
        [
            ("name", text("project")),
            ("repo", text(workspace.to_str().unwrap())),
            ("policyRevision", number(1)),
            (
                "policy",
                object([
                    ("limits", object([("timeouts", timeouts)])),
                    ("sandbox", sandbox),
                ]),
            ),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    if state
        .store()
        .get("effect-authorization", "current")
        .unwrap()
        .is_none()
    {
        put(
            state.store(),
            "effect-authorization",
            "current",
            [
                ("authorizationRevision", number(1)),
                ("roleGrants", object([])),
            ],
        );
    }
    let _ = state.store().delete("model-policy", "policy", None);
    close(&mut services);
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} in {dir:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// One handwork fixture: a product data dir, a project repo, and fake
/// vendor runtimes (fail/echo/hang) behind `runtime community add`.
struct Rig {
    _temp: tempfile::TempDir,
    dir: PathBuf,
    data: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    runtime_fail: String,
    runtime_echo: String,
    runtime_slow: String,
    leader: String,
}

impl Rig {
    fn new(name: &str) -> Self {
        // Not in TMPDIR: a socket path holds 107 bytes.
        let temp = tempfile::Builder::new()
            .prefix(&format!("wefton-handwork-{name}-"))
            .tempdir_in("/tmp")
            .unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let data = dir.join("data");
        let home = dir.join("home");
        let repo = dir.join("repo");
        for path in [&data, &home, &repo] {
            std::fs::create_dir(path).unwrap();
        }
        std::fs::write(
            data.join("sandbox.json"),
            r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
        )
        .unwrap();
        seed_project_state(&data, &repo, object([("totalMs", number(TURN_MS))]));
        std::fs::write(repo.join("README.md"), "base\n").unwrap();
        for step in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "handwork@example.invalid"],
            vec!["config", "user.name", "handwork"],
            vec!["config", "commit.gpgsign", "false"],
            vec!["add", "-A"],
            vec!["commit", "-qm", "initial"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(&step)
                    .current_dir(&repo)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "fixture git {step:?} failed"
            );
        }
        let mut rig = Self {
            _temp: temp,
            dir: dir.clone(),
            data,
            home,
            repo,
            runtime_fail: String::new(),
            runtime_echo: String::new(),
            runtime_slow: String::new(),
            leader: String::new(),
        };
        rig.runtime_fail = rig.add_runtime("unverified.handwork-fail", "handwork_fail");
        rig.runtime_echo = rig.add_runtime("unverified.handwork-echo", "handwork_echo");
        rig.runtime_slow = rig.add_runtime("unverified.handwork-slow", "handwork_fail_slow");
        seat_leader(&rig.data, PROJECT, &rig.runtime_fail);
        let acquired = rig.run(&["leader", "acquire", "--project", PROJECT]);
        assert_eq!(acquired["leaderId"].as_str().unwrap(), SEAT_LEADER);
        rig.leader = SEAT_LEADER.to_owned();
        rig
    }

    fn cli(&self) -> PathBuf {
        PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
    }

    fn command_with_env(&self, args: &[&str], extra: &[(&str, &str)]) -> std::process::Command {
        let mut cmd = wefton_testkit::command_from(self.cli());
        let state_home = self.dir.join("xdg-state");
        std::fs::create_dir_all(&state_home).unwrap();
        cmd.env_clear()
            .env("WEFTON_LANG", "en")
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &state_home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_RUNNER_AUTO_START", "0");
        for (key, value) in extra {
            cmd.env(key, value);
        }
        cmd.current_dir(&self.dir)
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&self.data);
        if args != ["status"] && args.first() != Some(&"doctor") {
            cmd.args(["--actor", ACTOR]);
        }
        cmd
    }

    fn call(&self, args: &[&str], timeout: Duration) -> Output {
        self.call_with_env(args, &[], timeout)
    }

    /// The same call but as another actor (the leader retries).
    fn call_as(&self, args: &[&str], actor: &str, timeout: Duration) -> Output {
        let mut cmd = wefton_testkit::command_from(self.cli());
        let state_home = self.dir.join("xdg-state");
        std::fs::create_dir_all(&state_home).unwrap();
        cmd.env_clear()
            .env("WEFTON_LANG", "en")
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &state_home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_RUNNER_AUTO_START", "0");
        cmd.current_dir(&self.dir)
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&self.data)
            .args(["--actor", actor]);
        let output =
            super::harness::ext::run_command_timeout(&mut cmd, timeout).expect("CLI finishes");
        println!(
            "handwork {args:?} as {actor} {} stdout={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        output
    }

    /// Run words printed by the product itself (they carry `--actor`
    /// already): only the rig's own flags are added, never another actor.
    fn call_raw(&self, args: &[&str], timeout: Duration) -> Output {
        let mut cmd = wefton_testkit::command_from(self.cli());
        let state_home = self.dir.join("xdg-state");
        std::fs::create_dir_all(&state_home).unwrap();
        cmd.env_clear()
            .env("WEFTON_LANG", "en")
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &state_home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_RUNNER_AUTO_START", "0");
        cmd.current_dir(&self.dir)
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&self.data);
        let output =
            super::harness::ext::run_command_timeout(&mut cmd, timeout).expect("CLI finishes");
        println!(
            "handwork raw {args:?} {} stdout={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        output
    }

    /// For commands whose plain text the test reads (`wait` events).
    fn call_plain(&self, args: &[&str], timeout: Duration) -> Output {
        let mut cmd = wefton_testkit::command_from(self.cli());
        let state_home = self.dir.join("xdg-state");
        std::fs::create_dir_all(&state_home).unwrap();
        cmd.env_clear()
            .env("WEFTON_LANG", "en")
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &state_home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_RUNNER_AUTO_START", "0");
        cmd.current_dir(&self.dir)
            .args(args)
            .args(["--data-dir"])
            .arg(&self.data)
            .args(["--actor", ACTOR]);
        let output =
            super::harness::ext::run_command_timeout(&mut cmd, timeout).expect("CLI finishes");
        println!(
            "handwork {args:?} {} stdout={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        output
    }

    fn call_with_env(&self, args: &[&str], extra: &[(&str, &str)], timeout: Duration) -> Output {
        let mut cmd = self.command_with_env(args, extra);
        let output =
            super::harness::ext::run_command_timeout(&mut cmd, timeout).expect("CLI finishes");
        println!(
            "handwork {args:?} {} stdout={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        output
    }

    fn run(&self, args: &[&str]) -> Value {
        let output = self.call(args, Duration::from_secs(90));
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout)
            .or_else(|_| {
                serde_json::from_slice::<Value>(
                    output
                        .stdout
                        .trim_ascii_end()
                        .rsplit(|byte| *byte == b'\n')
                        .next()
                        .unwrap(),
                )
            })
            .unwrap()
    }

    fn add_runtime(&self, id: &str, scenario: &str) -> String {
        let mut manifest: Value = serde_json::from_str(DEMO).unwrap();
        manifest["id"] = Value::String(id.into());
        manifest["launch"]["args"] = serde_json::json!([scenario]);
        let tag = id.replace('.', "-");
        let bin = self.dir.join(format!("wefton-fake-acp-{tag}"));
        std::fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &bin).unwrap();
        let manifest_path = self.dir.join(format!("manifest-{tag}.json"));
        std::fs::write(&manifest_path, manifest.to_string()).unwrap();
        // The manifest pins `demo.bundle` beside the binary; one shared
        // copy serves all three runtimes.
        std::fs::write(self.dir.join("demo.bundle"), b"bundle").unwrap();
        let hash = digest_bytes(&std::fs::read(&bin).unwrap());
        self.run(&[
            "runtime",
            "community",
            "add",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--runtime-binary",
            bin.to_str().unwrap(),
            "--pin-sha256",
            &hash,
            "--accept-unverified",
        ]);
        id.to_owned()
    }

    /// A gating reviewer row, seeded under the given id: no community
    /// runtime can gate, and this reviewer never runs a turn (the
    /// verdict is recorded by CLI).
    fn seed_reviewer(&self, id: &str) {
        let mut services = compose(&self.data);
        let state = &services.state_inputs().unwrap().state;
        let project = state.project_store(PROJECT).unwrap();
        put(
            project,
            "agents",
            id,
            [
                ("projectId", text(PROJECT)),
                ("role", text("reviewer")),
                ("name", text("reviewer")),
                ("status", text("IDLE")),
                ("runtimePluginId", text("openai.codex")),
                ("modelId", text("gpt-5.6-sol")),
                ("effort", text("high")),
                ("createdAt", text("2026-01-01T00:00:00.000Z")),
                (
                    "modelSelection",
                    object([("model", text("cell")), ("effort", text("cell"))]),
                ),
            ],
        );
        close(&mut services);
    }

    /// A worker seat with its folder, on the given runtime. No turn yet.
    fn spawn_seat(&self, name: &str, runtime: &str) -> String {
        let spawned = self.run(&[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            name,
            "--role",
            "worker",
            "--seat",
            "--runtime",
            runtime,
            "--model",
            "m-a",
            "--effort",
            "high",
            "--from",
            &self.leader,
        ]);
        spawned["agentId"].as_str().unwrap().to_owned()
    }

    fn seat_worktree(&self, agent: &str) -> PathBuf {
        let mut services = compose(&self.data);
        let state = &services.state_inputs().unwrap().state;
        let project = state.project_store(PROJECT).unwrap();
        let row = project.get("agents", agent).unwrap().unwrap();
        let worktree = match row.fields.get("worktree") {
            Some(JsonValue::String(path)) => PathBuf::from(path),
            other => panic!("seat {agent} has no worktree: {other:?}"),
        };
        close(&mut services);
        worktree
    }

    /// A task whose brief carries the given marker words to the vendor.
    /// Free text goes before the fields, where the checker ignores it.
    fn create_task(&self, markers: &str) -> String {
        let brief = format!(
            "Hand over half work markers: {markers}\n\ngoal: leave the marked half work behind\nacceptance: grep -q handwork README.md\nconstraints: change only the seat folder\n"
        );
        let path = self.dir.join(format!(
            "brief-{}.md",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, brief).unwrap();
        let created = self.run(&[
            "task",
            "create",
            "--brief-file",
            path.to_str().unwrap(),
            "--project",
            PROJECT,
        ]);
        created["id"]
            .as_str()
            .or(created["taskId"].as_str())
            .unwrap()
            .to_owned()
    }

    fn ask(&self, agent: &str, task: &str) -> Value {
        self.run(&[
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--agent",
            agent,
            "--task",
            task,
            "--from",
            &self.leader,
        ])
    }

    fn session_run(&self, agent: &str) -> Output {
        self.call(
            &[
                "session",
                "run",
                "--once",
                "--write",
                "--project",
                PROJECT,
                "--agent",
                agent,
            ],
            Duration::from_millis(TURN_MS) + Duration::from_secs(120),
        )
    }

    fn assign_message(&self, task: &str, seat: &str) -> String {
        let mut services = compose(&self.data);
        let state = &services.state_inputs().unwrap().state;
        let project = state.project_store(PROJECT).unwrap();
        let rows = project.list("messages", &|_| true).unwrap();
        let matches = |row: &&wefton_state_ports::store::StoredRecord| {
            row.fields.get("task_id") == Some(&text(task))
                && row.fields.get("type") == Some(&text("TASK_ASSIGN"))
                && row.fields.get("to") == Some(&text(seat))
        };
        // A re-ask leaves the withdrawn one behind: prefer the live one.
        let live = |row: &&wefton_state_ports::store::StoredRecord| {
            if row.fields.get("delivery_state") == Some(&text("FAILED")) {
                return wefton_feature_ports::request::load(project, &row.id)
                    .unwrap()
                    .is_some_and(|request| {
                        request.state == wefton_contracts::request::State::Waits
                    });
            }
            !matches!(
                row.fields.get("delivery_state"),
                Some(JsonValue::String(state))
                    if state == "WITHDRAWN" || state == "DELIVERED"
            )
        };
        let found = rows
            .iter()
            .filter(matches)
            .find(|row| live(row))
            .or_else(|| rows.iter().find(matches))
            .unwrap_or_else(|| panic!("no TASK_ASSIGN for {task} to {seat}: {rows:?}"));
        let id = found.id.clone();
        close(&mut services);
        id
    }

    fn blocker_text_opt(&self, seat: &str) -> Option<String> {
        let mut services = compose(&self.data);
        let state = &services.state_inputs().unwrap().state;
        let project = state.project_store(PROJECT).unwrap();
        let rows = project.list("messages", &|_| true).unwrap();
        let found = rows.iter().find(|row| {
            row.fields.get("type") == Some(&text("BLOCKER"))
                && row.fields.get("from") == Some(&text(seat))
        })?;
        let body = match found.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("text") {
                Some(JsonValue::String(text)) => text.clone(),
                other => panic!("BLOCKER has no text: {other:?}"),
            },
            other => panic!("BLOCKER has no body: {other:?}"),
        };
        close(&mut services);
        Some(body)
    }

    fn blocker_text(&self, seat: &str) -> String {
        self.blocker_text_opt(seat)
            .unwrap_or_else(|| panic!("no BLOCKER from {seat}"))
    }

    fn carried_work(&self, task: &str) -> JsonValue {
        let mut services = compose(&self.data);
        let state = &services.state_inputs().unwrap().state;
        let project = state.project_store(PROJECT).unwrap();
        let row = project.get("tasks", task).unwrap().unwrap();
        let carried = row
            .fields
            .get("carriedWork")
            .cloned()
            .unwrap_or(JsonValue::Null);
        close(&mut services);
        carried
    }
}

/// One failed-turn shape: which half work the vendor leaves behind.
struct Chain {
    markers: &'static str,
    want_commit: bool,
    want_files: &'static [&'static str],
}

impl Chain {
    fn changed() -> Self {
        Self {
            markers: "handwork-write-note",
            want_commit: false,
            want_files: &["handwork-note.txt"],
        }
    }
    fn commit() -> Self {
        Self {
            markers: "handwork-commit-fix",
            want_commit: true,
            want_files: &[],
        }
    }
    fn both() -> Self {
        Self {
            markers: "handwork-write-note handwork-commit-fix",
            want_commit: true,
            want_files: &["handwork-note.txt"],
        }
    }
}

/// The full proof chain for one failed-turn shape: the vendor fails at
/// its end; the notice names commits, files, folder and resume command;
/// a fresh `wait` returns it at once; `message retry` refuses with the
/// one way on; `task hand-over` to another vendor's seat carries the
/// work; the old folder is untouched.
fn failed_chain(name: &str, chain: &Chain) {
    let rig = Rig::new(name);
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let w2tree = rig.seat_worktree(&w2);
    assert_ne!(w1tree, w2tree, "two seats, two folders");
    let task = rig.create_task(chain.markers);
    rig.ask(&w1, &task);
    let run = rig.session_run(&w1);
    println!(
        "handwork turn exit: {} stdout={} stderr={}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );

    chain_tail(&rig, w1, w2, w1tree, w2tree, task, chain);
}

/// The shared tail after a failed turn settled: the kept work, notice,
/// wait, retry (in flight, then withdrawn), the printed re-ask run for
/// real, and the hand-over with its folder checks.
#[allow(clippy::too_many_arguments)]
fn chain_tail(
    rig: &Rig,
    w1: String,
    w2: String,
    w1tree: PathBuf,
    w2tree: PathBuf,
    task: String,
    chain: &Chain,
) {
    // The half work the vendor left behind, read live from its folder.
    let vendor_commit = if chain.want_commit {
        let log = git(&w1tree, &["log", "--format=%H %s"]);
        let sha = log
            .lines()
            .find(|line| line.contains("half work"))
            .unwrap_or_else(|| panic!("vendor committed: {log}"))
            .split_whitespace()
            .next()
            .unwrap()
            .to_string();
        assert_eq!(sha.len(), 40);
        Some(sha)
    } else {
        None
    };
    for file in chain.want_files {
        assert!(
            w1tree.join(file).is_file(),
            "uncommitted {file} lies in the old seat"
        );
    }

    // NOTICE: the failed turn's BLOCKER names what is there.
    let notice = rig.blocker_text(&w1);
    assert!(
        notice.contains(&format!("Work folder: {}", w1tree.display())),
        "folder: {notice}"
    );
    assert!(
        notice.contains("To go on: `wefton agent ask"),
        "resume: {notice}"
    );
    assert!(
        notice.contains(&format!("--agent {w1} --task {task}")),
        "resume names seat and task: {notice}"
    );
    if let Some(sha) = &vendor_commit {
        assert!(notice.contains(sha), "the kept commit is named: {notice}");
    }
    // Committed files count as changed too: the evidence covers the
    // whole turn, not only what is still uncommitted.
    let changed = chain.want_files.len() + usize::from(chain.want_commit);
    assert!(
        notice.contains(&format!("with {changed} changed file(s)")),
        "changed count: {notice}"
    );

    // WAIT: a fresh wait returns the failure at once, never "no events".
    let waited = rig.call_plain(
        &["wait", "--project", PROJECT, "--timeout", "10"],
        Duration::from_secs(60),
    );
    let seen = format!(
        "{}\n{}",
        String::from_utf8_lossy(&waited.stdout),
        String::from_utf8_lossy(&waited.stderr)
    );
    assert!(!seen.contains("no events"), "failure surfaces: {seen}");
    assert!(seen.contains("BLOCKER"), "the BLOCKER event: {seen}");

    // RETRY while the redelivery is still pending: not retryable, and
    // the way on is the wait for its turn.
    let assign = rig.assign_message(&task, &w1);
    let leader_actor = format!("agent:{}", rig.leader);
    let retried = rig.call_as(
        &["message", "retry", &assign],
        &leader_actor,
        Duration::from_secs(30),
    );
    assert!(!retried.status.success(), "retry refuses: {retried:?}");
    let refused = String::from_utf8_lossy(&retried.stderr).into_owned();
    assert!(refused.contains("not retryable"), "{refused}");
    assert!(refused.contains("still in flight"), "{refused}");
    assert!(refused.contains("wefton wait"), "the wait on: {refused}");

    // The leader stops the turn; retry then prints the one command that
    // sets it going again on the kept work.
    let withdrawn = rig.call_as(
        &["message", "withdraw", &assign],
        &leader_actor,
        Duration::from_secs(30),
    );
    assert!(
        withdrawn.status.success(),
        "withdraw stops it: {withdrawn:?}"
    );
    let retried = rig.call_as(
        &["message", "retry", &assign],
        &leader_actor,
        Duration::from_secs(30),
    );
    assert!(!retried.status.success(), "retry refuses: {retried:?}");
    let refused = String::from_utf8_lossy(&retried.stderr).into_owned();
    assert!(
        refused.contains(&format!("wefton agent ask --agent {w1} --task {task}")),
        "the way on: {refused}"
    );

    // The printed command sets the turn going again for real.
    let printed = refused
        .find("wefton agent ask")
        .map(|at| {
            refused[at..]
                .split('`')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .skip(1)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert!(!printed.is_empty(), "a runnable command: {refused}");
    let words: Vec<&str> = printed.iter().map(String::as_str).collect();
    let asked = rig.call_raw(&words, Duration::from_secs(60));
    assert!(asked.status.success(), "the printed ask runs: {asked:?}");
    let rerun = rig.session_run(&w1);
    println!(
        "handwork re-ask turn exit: {} stdout={} stderr={}",
        rerun.status,
        String::from_utf8_lossy(&rerun.stdout),
        String::from_utf8_lossy(&rerun.stderr),
    );
    // Stop the redelivery again before the hand-over.
    let assign2 = rig.assign_message(&task, &w1);
    assert_ne!(assign2, assign, "the new ask owns its own redelivery");
    let withdrawn = rig.call_as(
        &["message", "withdraw", &assign2],
        &leader_actor,
        Duration::from_secs(30),
    );
    assert!(
        withdrawn.status.success(),
        "withdraw stops it: {withdrawn:?}"
    );

    // HAND-OVER to another vendor's seat: the new seat's branch and
    // worktree start at the carried commit, with all of the old work.
    let before_old = git(&w1tree, &["status", "--porcelain"]);
    let before_old_head = git(&w1tree, &["rev-parse", "HEAD"]);
    let before_new_head = git(&w2tree, &["rev-parse", "HEAD"]);
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    let said = String::from_utf8_lossy(&handed.stderr).into_owned();
    assert!(
        said.contains(&format!("Work of {w1} is in your branch")),
        "the hand-over says whose work is in the branch: {said}"
    );

    // What is in the new folder: its branch stands at the carried
    // commit — the old head plus one marked commit with the files —
    // and its worktree holds the files themselves.
    let carried = git(&w2tree, &["rev-parse", "HEAD"]);
    assert_eq!(carried.len(), 40);
    assert_ne!(carried, before_new_head, "the new seat's branch moved");
    git(
        &w2tree,
        &["merge-base", "--is-ancestor", &before_old_head, "HEAD"],
    );
    let log = git(&w2tree, &["log", "--format=%H %s"]);
    if chain.want_commit {
        assert!(
            log.lines().any(|line| line.contains("half work")),
            "the old seat's commit is in the new branch: {log}"
        );
    }
    if !chain.want_files.is_empty() {
        assert_eq!(
            git(&w2tree, &["log", "-1", "--format=%s"]),
            format!("unfinished work of {w1}"),
            "the branch tip is the marked commit"
        );
        for file in chain.want_files {
            let shown = String::from_utf8_lossy(&std::fs::read(w2tree.join(file)).unwrap())
                .trim()
                .to_string();
            let kept = String::from_utf8_lossy(&std::fs::read(w1tree.join(file)).unwrap())
                .trim()
                .to_string();
            assert_eq!(shown, kept, "{file} lies in the new worktree");
        }
    } else {
        assert_eq!(carried, before_old_head, "commit-only carries the old head");
    }
    assert_eq!(
        git(&w2tree, &["status", "--porcelain"]),
        "",
        "the new seat is clean"
    );
    // The old folder is left as it was.
    assert_eq!(git(&w1tree, &["rev-parse", "HEAD"]), before_old_head);
    assert_eq!(git(&w1tree, &["status", "--porcelain"]), before_old);

    // The record says what lies where, and the task's base stays the
    // old one (here the new seat stood on it too).
    let JsonValue::Object(carried_work) = rig.carried_work(&task) else {
        panic!("carriedWork is recorded");
    };
    assert_eq!(
        carried_work.get("state"),
        Some(&text("carried")),
        "{carried_work:?}"
    );
    assert_eq!(
        carried_work.get("from"),
        Some(&text(&w1)),
        "{carried_work:?}"
    );
    assert_eq!(carried_work.get("to"), Some(&text(&w2)), "{carried_work:?}");
    let vendor_commits = log
        .lines()
        .filter(|line| line.contains("half work"))
        .count() as u64;
    let want_commits = vendor_commits + u64::from(!chain.want_files.is_empty());
    assert_eq!(
        carried_work.get("commits"),
        Some(&number(want_commits)),
        "{carried_work:?}"
    );
    if chain.want_files.is_empty() {
        assert_eq!(
            carried_work.get("unfinished"),
            Some(&JsonValue::Null),
            "{carried_work:?}"
        );
    } else {
        assert_eq!(
            carried_work.get("unfinished"),
            Some(&text(&carried)),
            "{carried_work:?}"
        );
    }
    assert_eq!(
        task_field(&rig.data, &task, "assignedBase"),
        before_new_head,
        "the task's base stays the old one"
    );
}

/// One task-row field, read live.
fn task_field(data: &Path, task: &str, key: &str) -> String {
    let mut services = compose(data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let row = project.get("tasks", task).unwrap().unwrap();
    let field = match row.fields.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("task {task} field {key}: {other:?}"),
    };
    close(&mut services);
    field
}

/// Git without asserting: `None` when the command fails (a missing ref).
#[allow(dead_code)]
fn git_opt(dir: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[test]
fn real_iso_handwork_fail_changed_notice_wait_retry_handover() {
    failed_chain("fail-changed", &Chain::changed());
}

#[test]
fn real_iso_handwork_fail_commit_notice_wait_retry_handover() {
    failed_chain("fail-commit", &Chain::commit());
}

#[test]
fn real_iso_handwork_fail_both_notice_wait_retry_handover() {
    failed_chain("fail-both", &Chain::both());
}

/// The new seat's brief names the carried work as unproven: its turn
/// echoes the prompt back, and the paragraph is in it.
#[test]
fn real_iso_handwork_handover_brief_names_carried_work() {
    let rig = Rig::new("brief");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let task = rig.create_task("handwork-write-note handwork-commit-fix");
    rig.ask(&w1, &task);
    let _ = rig.session_run(&w1);
    // The failed turn's redelivery is still pending; the leader stops it
    // before the hand-over, like the busy refusal tells it to.
    let leader_actor = format!("agent:{}", rig.leader);
    let assign = rig.assign_message(&task, &w1);
    let withdrawn = rig.call_as(
        &["message", "withdraw", &assign],
        &leader_actor,
        Duration::from_secs(30),
    );
    assert!(
        withdrawn.status.success(),
        "withdraw stops it: {withdrawn:?}"
    );
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    rig.ask(&w2, &task);
    let echo = rig.session_run(&w2);
    let mut reply = format!(
        "{}\n{}",
        String::from_utf8_lossy(&echo.stdout),
        String::from_utf8_lossy(&echo.stderr)
    );
    // Plus whatever the turn settled: only these rows attribute.
    let mut services = compose(&rig.data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    for collection in ["reply-settlements", "settled-replies", "messages"] {
        for row in project.list(collection, &|_| true).unwrap_or_default() {
            let fields = format!("{:?}", row.fields);
            if fields.contains(&w2) {
                reply.push('\n');
                reply.push_str(&fields);
            }
        }
    }
    close(&mut services);
    assert!(
        reply.contains("handwork-echo-begin"),
        "the echo turn answered: {reply}"
    );
    assert!(
        reply.contains(&format!("Work of {w1} is in your branch: 2 commit(s)")),
        "brief names the old seat's commits in the branch: {reply}"
    );
    assert!(reply.contains("UNPROVEN"), "brief says unproven: {reply}");
    assert!(
        reply.contains(&format!("unfinished work of {w1}")),
        "brief names the marked commit: {reply}"
    );
    assert!(
        reply.contains("RETRY-COMMIT:"),
        "brief lists the carried commits: {reply}"
    );
}

/// A kill between the worker's commit and its report: the slow vendor
/// does its work, then sleeps; the test ends the turn's own process
/// mid-sleep, the next run settles the failure, and the same chain
/// holds on the kept work.
fn killed_chain(name: &str, chain: &Chain) {
    let rig = Rig::new(name);
    let w1 = rig.spawn_seat("w1", &rig.runtime_slow);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let w2tree = rig.seat_worktree(&w2);
    let task = rig.create_task(chain.markers);
    rig.ask(&w1, &task);

    let mut child = rig
        .command_with_env(
            &[
                "session",
                "run",
                "--once",
                "--write",
                "--project",
                PROJECT,
                "--agent",
                &w1,
            ],
            &[],
        )
        .spawn()
        .expect("session run starts");
    assert!(child.id() > 1, "only my own child is ever ended");
    // Wait until the slow vendor did its work inside the turn; it then
    // sleeps 15 s before its report, which is the kill window.
    let deadline = std::time::Instant::now() + Duration::from_secs(150);
    loop {
        if let Some(status) = child.try_wait().expect("poll the turn") {
            panic!("the turn ended {status} before the kill");
        }
        let done = if chain.want_commit {
            git(&w1tree, &["log", "--oneline"]).contains("half work")
        } else {
            chain
                .want_files
                .iter()
                .all(|file| w1tree.join(file).is_file())
        };
        if done {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the vendor never did its work"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    child.kill().expect("kill my own child");
    let status = child.wait().expect("reap my own child");
    assert!(!status.success(), "the killed turn did not pass");

    // The kept work survived the kill, in the old seat.
    if chain.want_commit {
        assert!(
            git(&w1tree, &["log", "--oneline"]).contains("half work"),
            "the commit survived"
        );
    }
    for file in chain.want_files {
        assert!(
            w1tree.join(file).is_file(),
            "uncommitted {file} survived the kill"
        );
    }

    // The kill landed before the report: no notice settled yet.
    assert!(
        rig.blocker_text_opt(&w1).is_none(),
        "the killed turn settled nothing"
    );

    // Recover the dead owner and let the runner release the first retry
    // at its real deadline. Keep launches paused for the session below.
    let id = rig.assign_message(&task, &w1);
    let round = || {
        let output = rig.call(
            &["runner", "run", "--once", "--paused", "--project", PROJECT],
            Duration::from_secs(30),
        );
        assert!(output.status.success(), "recovery round: {output:?}");
        let mut services = compose(&rig.data);
        let project = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let request = wefton_feature_ports::request::load(project, &id)
            .unwrap()
            .unwrap();
        close(&mut services);
        request
    };
    let waiting = round();
    assert_eq!(waiting.state, wefton_contracts::request::State::Waits);
    assert_eq!(waiting.tries, 1);
    let due = waiting.next_ms.unwrap();
    assert_eq!(due - waiting.broken_ms.unwrap(), 10_000);
    let now = wefton_state_ports::stall_zero_results::epoch_ms(std::time::SystemTime::now());
    std::thread::sleep(Duration::from_millis(due.saturating_sub(now).min(10_000)));
    assert_eq!(round().state, wefton_contracts::request::State::Queued);

    // The re-delivered turn fails at its end. The same chain holds on
    // the kept work after.
    let rerun = rig.session_run(&w1);
    println!(
        "handwork post-kill turn exit: {} stdout={} stderr={}",
        rerun.status,
        String::from_utf8_lossy(&rerun.stdout),
        String::from_utf8_lossy(&rerun.stderr),
    );
    chain_tail(&rig, w1, w2, w1tree, w2tree, task, chain);
}

#[test]
fn real_iso_handwork_killed_changed_notice_wait_retry_handover() {
    killed_chain("killed-changed", &Chain::changed());
}

#[test]
fn real_iso_handwork_killed_commit_notice_wait_retry_handover() {
    killed_chain("killed-commit", &Chain::commit());
}

#[test]
fn real_iso_handwork_killed_both_notice_wait_retry_handover() {
    killed_chain("killed-both", &Chain::both());
}

/// A kill between each two hand-over steps: the process ends abruptly,
/// and the same hand-over run again finishes it — same contents, never
/// a duplicate commit. While unfinished no worker starts; a move that
/// already landed finishes at the next start instead. No turns here;
/// the work is the folders' truth.
#[test]
fn real_iso_handwork_handover_dies_between_steps_then_rerun_finishes() {
    let rig = Rig::new("die");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w1tree = rig.seat_worktree(&w1);
    for die_after in ["mark", "build", "branch", "move", "record"] {
        // A fresh task and a fresh new seat per step: the ask stands the
        // old seat back at main, and the new seat holds nothing yet.
        let w2 = rig.spawn_seat(&format!("w2-{die_after}"), &rig.runtime_echo);
        let w2tree = rig.seat_worktree(&w2);
        // Each task needs its own brief: creation refuses duplicates.
        let task = rig.create_task(&format!("die-{die_after}"));
        rig.ask(&w1, &task);
        // The ask may remake the seat's folder; its identity with it.
        git(
            &w1tree,
            &["config", "user.email", "handwork@example.invalid"],
        );
        git(&w1tree, &["config", "user.name", "handwork"]);
        git(&w1tree, &["config", "commit.gpgsign", "false"]);
        let tag = format!("step-{die_after}");
        std::fs::write(w1tree.join("README.md"), format!("base\n{tag}\n")).unwrap();
        git(&w1tree, &["add", "README.md"]);
        git(&w1tree, &["commit", "-qm", &format!("repair {tag}")]);
        std::fs::write(w1tree.join("notes.txt"), format!("half {tag}\n")).unwrap();
        let before_old_head = git(&w1tree, &["rev-parse", "HEAD"]);
        let killed = rig.call_with_env(
            &[
                "task",
                "hand-over",
                &task,
                "--project",
                PROJECT,
                "--agent",
                &w2,
            ],
            &[("WEFTON_HANDOVER_DIE_AFTER", die_after)],
            Duration::from_secs(90),
        );
        assert_eq!(
            killed.status.code(),
            Some(97),
            "killed after {die_after}: {killed:?}"
        );
        if matches!(die_after, "mark" | "build" | "branch") {
            // Before the move the task stays with the old seat, and no
            // worker starts on it: every ask refuses until the same
            // hand-over runs again.
            assert_eq!(task_field(&rig.data, &task, "assignee"), w1);
            let refused = rig.call(
                &[
                    "agent",
                    "ask",
                    "--project",
                    PROJECT,
                    "--agent",
                    &w1,
                    "--task",
                    &task,
                    "--from",
                    &rig.leader,
                ],
                Duration::from_secs(90),
            );
            assert!(!refused.status.success(), "ask refuses: {refused:?}");
            let said = format!(
                "{}\n{}",
                String::from_utf8_lossy(&refused.stdout),
                String::from_utf8_lossy(&refused.stderr)
            );
            assert!(
                said.contains("unfinished") && said.contains(&w2),
                "ask names the unfinished hand-over: {said}"
            );
        }
        if die_after == "move" {
            // The move already landed: the next start finishes the
            // hand-over itself, and the new seat's turn begins on it.
            rig.ask(&w2, &task);
            assert_eq!(task_field(&rig.data, &task, "assignee"), w2);
        } else {
            let handed = rig.call(
                &[
                    "task",
                    "hand-over",
                    &task,
                    "--project",
                    PROJECT,
                    "--agent",
                    &w2,
                ],
                Duration::from_secs(90),
            );
            if !handed.status.success() {
                println!(
                    "PROBE w1 status: {:?}",
                    git(&w1tree, &["status", "--porcelain"])
                );
                println!(
                    "PROBE w1 log: {:?}",
                    git(&w1tree, &["log", "--oneline", "-5"])
                );
                println!(
                    "PROBE w2 status: {:?}",
                    git(&w2tree, &["status", "--porcelain"])
                );
                println!(
                    "PROBE w2 log: {:?}",
                    git(&w2tree, &["log", "--oneline", "-5"])
                );
                let mut services = compose(&rig.data);
                let state = &services.state_inputs().unwrap().state;
                let project = state.project_store(PROJECT).unwrap();
                let row = project.get("tasks", &task).unwrap().unwrap();
                println!(
                    "PROBE task carriedWork: {:?}",
                    row.fields.get("carriedWork")
                );
                println!("PROBE task assignee: {:?}", row.fields.get("assignee"));
                close(&mut services);
            }
            assert!(handed.status.success(), "re-run finishes: {handed:?}");
        }
        // The new seat's branch stands at the carried commit: the old
        // head in its history, exactly one marked commit on top, the
        // files in its worktree, clean.
        git(
            &w2tree,
            &["merge-base", "--is-ancestor", &before_old_head, "HEAD"],
        );
        let marked = git(&w2tree, &["log", "--format=%s"])
            .lines()
            .filter(|line| line.starts_with("unfinished work of "))
            .count();
        assert_eq!(marked, 1, "never twice after {die_after}");
        assert_eq!(
            git(&w2tree, &["log", "-1", "--format=%s"]),
            format!("unfinished work of {w1}"),
            "tip after {die_after}"
        );
        assert_eq!(
            std::fs::read_to_string(w2tree.join("notes.txt")).unwrap(),
            format!("half {tag}\n"),
            "contents after {die_after}"
        );
        assert_eq!(
            git(&w2tree, &["status", "--porcelain"]),
            "",
            "clean after {die_after}"
        );
        // The old folder is left as it was.
        assert_eq!(git(&w1tree, &["rev-parse", "HEAD"]), before_old_head);
        assert_eq!(
            std::fs::read_to_string(w1tree.join("notes.txt")).unwrap(),
            format!("half {tag}\n"),
            "old notes after {die_after}"
        );
        let JsonValue::Object(carried) = rig.carried_work(&task) else {
            panic!("carriedWork is recorded after {die_after}");
        };
        assert_eq!(
            carried.get("state"),
            Some(&text("carried")),
            "record after {die_after}"
        );
        assert_eq!(
            carried.get("commits"),
            Some(&number(2)),
            "record after {die_after}"
        );
    }
}

#[test]
fn real_iso_hhand_first_assignment_retry_unblocks_ask() {
    let rig = Rig::new("first");
    let worker = rig.spawn_seat("first", &rig.runtime_echo);
    let task = rig.create_task("first hand-over");
    let hand = [
        "task",
        "hand-over",
        &task,
        "--project",
        PROJECT,
        "--agent",
        &worker,
    ];
    let marked = rig.call_with_env(
        &hand,
        &[("WEFTON_HANDOVER_DIE_AFTER", "mark")],
        Duration::from_secs(90),
    );
    assert_eq!(marked.status.code(), Some(97), "{marked:?}");
    let interrupted = rig.call_with_env(
        &hand,
        &[("WEFTON_HANDOVER_DIE_AFTER", "move")],
        Duration::from_secs(90),
    );
    assert_eq!(interrupted.status.code(), Some(97), "{interrupted:?}");
    assert_eq!(task_field(&rig.data, &task, "assignee"), worker);
    rig.run(&hand);
    rig.ask(&worker, &task);
    let JsonValue::Object(record) = rig.carried_work(&task) else {
        panic!("missing first hand-over");
    };
    assert_eq!(record.get("state"), Some(&text("none")));
    assert_eq!(record.get("to"), Some(&text(&worker)));
}

#[test]
fn real_iso_hhand_interrupted_skip_does_not_require_carrying_oversized_work() {
    let rig = Rig::new("skip");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let task = rig.create_task("explicitly skip oversized work");
    rig.ask(&old, &task);
    let file = rig.seat_worktree(&old).join("big.bin");
    std::fs::write(&file, vec![b'x'; 9 * 1024 * 1024]).unwrap();
    let interrupted = rig.call_with_env(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &new,
            "--without-work",
        ],
        &[("WEFTON_HANDOVER_DIE_AFTER", "mark")],
        Duration::from_secs(90),
    );
    assert_eq!(interrupted.status.code(), Some(97), "{interrupted:?}");
    let inbox = rig.run(&["inbox", "--project", PROJECT]);
    assert!(
        inbox
            .to_string()
            .contains(&format!("--agent {new} --without-work")),
        "{inbox}"
    );
    // The decision survives a plain re-run too.
    rig.run(&[
        "task",
        "hand-over",
        &task,
        "--project",
        PROJECT,
        "--agent",
        &new,
    ]);
    let JsonValue::Object(record) = rig.carried_work(&task) else {
        panic!("missing skip");
    };
    assert_eq!(record.get("state"), Some(&text("skipped")));
    assert!(file.is_file());
    assert!(!rig.seat_worktree(&new).join("big.bin").exists());
}

#[test]
fn real_iso_hhand_retirement_cannot_strand_an_unfinished_handover() {
    let rig = Rig::new("retire");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let task = rig.create_task("interrupted hand-over");
    rig.ask(&old, &task);
    std::fs::write(rig.seat_worktree(&old).join("notes.txt"), "half work").unwrap();
    let hand = [
        "task",
        "hand-over",
        &task,
        "--project",
        PROJECT,
        "--agent",
        &new,
    ];
    let interrupted = rig.call_with_env(
        &hand,
        &[("WEFTON_HANDOVER_DIE_AFTER", "branch")],
        Duration::from_secs(90),
    );
    assert_eq!(interrupted.status.code(), Some(97), "{interrupted:?}");
    assert_eq!(task_field(&rig.data, &task, "assignee"), old);
    let tip = git(&rig.seat_worktree(&new), &["rev-parse", "HEAD"]);
    let retire = |seat: &str| {
        rig.call(
            &["agent", "retire", seat, "--keep-refs", "--project", PROJECT],
            Duration::from_secs(90),
        )
    };
    for seat in [&new, &old] {
        let out = retire(seat);
        assert!(!out.status.success(), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(&format!("task hand-over {task} --agent {new}")),
            "{stderr}"
        );
    }
    rig.run(&hand);
    assert!(retire(&old).status.success());
    rig.ask(&new, &task);
    let inbox = rig.run(&["inbox", "--project", PROJECT]);
    let waiting: Vec<_> = inbox["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["kind"] == "request" && item["task"] == task)
        .collect();
    assert_eq!(waiting.len(), 1, "{inbox}");
    assert!(
        waiting[0]["text"].as_str().unwrap().contains(&new),
        "{inbox}"
    );
    let shown = rig.call_plain(
        &["task", "show", &task, "--project", PROJECT],
        Duration::from_secs(90),
    );
    assert!(shown.status.success(), "{shown:?}");
    let shown = String::from_utf8_lossy(&shown.stdout);
    assert!(
        !shown.contains("the seat retired") && shown.contains(&new),
        "{shown}"
    );
    let dest = rig.seat_worktree(&new);
    assert_eq!(git(&dest, &["rev-parse", "HEAD"]), tip);
    assert_eq!(
        std::fs::read_to_string(dest.join("notes.txt")).unwrap(),
        "half work"
    );
}

#[test]
fn real_iso_hhand_retired_destination_can_be_replaced_before_the_move() {
    let rig = Rig::new("reroute");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let gone = rig.spawn_seat("gone", &rig.runtime_echo);
    let live = rig.spawn_seat("live", &rig.runtime_echo);
    let task = rig.create_task("replace retired destination");
    rig.ask(&old, &task);
    let original = rig.seat_worktree(&old);
    let abandoned = rig.seat_worktree(&gone);
    std::fs::write(original.join("notes.txt"), "half work").unwrap();
    let interrupted = rig.call_with_env(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &gone,
        ],
        &[("WEFTON_HANDOVER_DIE_AFTER", "branch")],
        Duration::from_secs(90),
    );
    assert_eq!(interrupted.status.code(), Some(97), "{interrupted:?}");
    let tip = git(&abandoned, &["rev-parse", "HEAD"]);
    // Retirement won before the destination was reserved.
    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .update("agents", &gone, None, &mut |row| {
            row.fields.insert("status".into(), text("RETIRED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
    let inbox = rig.run(&["inbox", "--project", PROJECT]);
    assert!(
        inbox
            .to_string()
            .contains(&format!("task hand-over {task} --agent {live}")),
        "{inbox}"
    );
    rig.run(&[
        "task",
        "hand-over",
        &task,
        "--project",
        PROJECT,
        "--agent",
        &live,
    ]);
    rig.ask(&live, &task);
    assert_eq!(task_field(&rig.data, &task, "assignee"), live);
    assert_eq!(git(&abandoned, &["rev-parse", "HEAD"]), tip);
    for tree in [original, abandoned, rig.seat_worktree(&live)] {
        assert_eq!(
            std::fs::read_to_string(tree.join("notes.txt")).unwrap(),
            "half work"
        );
    }
}

/// A project without git is not refused: the hand-over proceeds
/// with a word, names the files that stay behind, and the new seat's
/// brief says so.
#[test]
fn real_iso_handwork_handover_nogit_proceeds_with_word() {
    let rig = Rig::new("nogit");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    // The seat's folder loses git but keeps files: half work outside
    // any repository.
    std::fs::remove_dir_all(w1tree.join(".git")).unwrap();
    std::fs::write(w1tree.join("half.txt"), "half\n").unwrap();
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    let said = String::from_utf8_lossy(&handed.stderr).into_owned();
    assert!(said.contains("not a git repository"), "{said}");
    assert!(said.contains("half.txt"), "{said}");
    assert_eq!(task_field(&rig.data, &task, "assignee"), w2);
    let JsonValue::Object(carried) = rig.carried_work(&task) else {
        panic!("the word is recorded");
    };
    assert_eq!(carried.get("state"), Some(&text("none")), "{carried:?}");
    assert_eq!(carried.get("ignoredTotal"), Some(&number(2)), "{carried:?}");
    let names = format!("{:?}", carried.get("ignoredNames"));
    assert!(names.contains("half.txt"), "{carried:?}");
    // The new seat's brief names what stayed behind.
    rig.ask(&w2, &task);
    let echo = rig.session_run(&w2);
    let mut reply = format!(
        "{}\n{}",
        String::from_utf8_lossy(&echo.stdout),
        String::from_utf8_lossy(&echo.stderr)
    );
    // Plus whatever the turn settled: only these rows attribute.
    let mut services = compose(&rig.data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    for collection in ["reply-settlements", "settled-replies", "messages"] {
        for row in project.list(collection, &|_| true).unwrap_or_default() {
            let fields = format!("{:?}", row.fields);
            if fields.contains(&w2) {
                reply.push('\n');
                reply.push_str(&fields);
            }
        }
    }
    close(&mut services);
    assert!(reply.contains("half.txt"), "brief names the file: {reply}");
    assert!(
        reply.contains("carries no work"),
        "brief says nothing was carried: {reply}"
    );
}

/// A folder that cannot even be listed refuses loudly and names the
/// folder; the task stays put, and only --without-work proceeds,
/// recording the decision.
#[test]
fn real_iso_handwork_handover_unreadable_names_folder_then_without_work() {
    let rig = Rig::new("unreadable");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    // The seat's folder turns into something no listing can read. A
    // plain file in its place refuses on every user, root included.
    let kept = rig.dir.join("w1tree-kept");
    std::fs::rename(&w1tree, &kept).unwrap();
    std::fs::write(&w1tree, "not a folder\n").unwrap();
    let refused = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
        ],
        Duration::from_secs(90),
    );
    assert!(!refused.status.success(), "unreadable refuses");
    let err = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(err.contains("handover_carry_unreadable"), "{err}");
    assert!(
        err.contains(w1tree.to_str().unwrap()),
        "names the folder: {err}"
    );
    // The refusal lands before the move: the task stays with the old seat.
    assert_eq!(task_field(&rig.data, &task, "assignee"), w1);
    // Only the leader's word proceeds: the move goes on, nothing is
    // carried, and the decision is recorded for the brief.
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
            "--without-work",
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    let said = String::from_utf8_lossy(&handed.stderr).into_owned();
    assert!(said.contains("WITHOUT"), "{said}");
    let JsonValue::Object(carried) = rig.carried_work(&task) else {
        panic!("the skip is recorded");
    };
    assert_eq!(carried.get("state"), Some(&text("skipped")), "{carried:?}");
    assert_eq!(carried.get("from"), Some(&text(&w1)), "{carried:?}");
}

/// Work over the carry limit refuses before the move: the task stays
/// with the old seat and names the folder.
#[test]
fn real_iso_handwork_handover_too_large_refuses_before_the_move() {
    let rig = Rig::new("toolarge");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    std::fs::write(w1tree.join("big.bin"), vec![b'x'; 9 * 1024 * 1024]).unwrap();
    let refused = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
        ],
        Duration::from_secs(90),
    );
    assert!(!refused.status.success(), "too large refuses");
    let err = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(err.contains("carry limit"), "{err}");
    assert!(
        err.contains(w1tree.to_str().unwrap()),
        "names the folder: {err}"
    );
    // The refusal lands before any mutation: the task stays with the
    // old seat, and no carry record was written.
    assert_eq!(task_field(&rig.data, &task, "assignee"), w1);
    assert_eq!(
        rig.carried_work(&task),
        JsonValue::Null,
        "no carry record on refusal"
    );
    std::fs::remove_file(w1tree.join("big.bin")).unwrap();
}

/// Only the leader's explicit word proceeds without the work: the move
/// goes on, the new seat stays clean, and the decision is recorded for
/// its brief.
#[test]
fn real_iso_handwork_handover_without_work_records_the_decision() {
    let rig = Rig::new("without");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let w2tree = rig.seat_worktree(&w2);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    std::fs::write(w1tree.join("README.md"), "base\nold line\n").unwrap();
    git(&w1tree, &["commit", "-qam", "old repair"]);
    std::fs::write(rig.repo.join("README.md"), "base\nnew line\n").unwrap();
    git(&rig.repo, &["commit", "-qam", "main moves"]);
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
            "--without-work",
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    let said = String::from_utf8_lossy(&handed.stderr).into_owned();
    assert!(said.contains("WITHOUT"), "{said}");
    assert!(
        said.contains(w1tree.to_str().unwrap()),
        "names the folder: {said}"
    );
    assert_eq!(
        git(&w2tree, &["log", "--format=%s"]),
        "main moves\ninitial",
        "nothing was carried"
    );
    // No branch move happens — but the move's own earlier fetch
    // stands, since --without-work skips only the carry.
    let short: String = task.trim_start_matches("task_").chars().take(12).collect();
    assert_eq!(
        git(&w2tree, &["rev-parse", "HEAD"]),
        git(&rig.repo, &["rev-parse", "main"]),
        "the new seat's branch never moved"
    );
    assert_eq!(
        git(
            &w2tree,
            &["rev-parse", &format!("refs/wefton/earlier/{short}")]
        ),
        git(&w1tree, &["rev-parse", "HEAD"]),
        "the move's own earlier fetch stands"
    );
    let JsonValue::Object(carried) = rig.carried_work(&task) else {
        panic!("the skip is recorded");
    };
    assert_eq!(carried.get("state"), Some(&text("skipped")), "{carried:?}");
    assert_eq!(carried.get("from"), Some(&text(&w1)), "{carried:?}");
    assert_eq!(
        carried.get("reason"),
        Some(&text("leader-decision")),
        "{carried:?}"
    );
}

/// Ignored files are left with a word: they stay in the old seat,
/// are named in the hand-over's word and the record, and never refuse
/// or travel. The committed ignore rule travels in the branch.
#[test]
fn real_iso_handwork_handover_leaves_ignored_files_with_a_word() {
    let rig = Rig::new("ignored");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let w2tree = rig.seat_worktree(&w2);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    git(
        &w1tree,
        &["config", "user.email", "handwork@example.invalid"],
    );
    git(&w1tree, &["config", "user.name", "handwork"]);
    git(&w1tree, &["config", "commit.gpgsign", "false"]);
    std::fs::write(w1tree.join(".gitignore"), "*.local\n").unwrap();
    git(&w1tree, &["add", ".gitignore"]);
    git(&w1tree, &["commit", "-qm", "ignore seat files"]);
    std::fs::write(w1tree.join("seat.local"), "old seat\n").unwrap();
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    let said = String::from_utf8_lossy(&handed.stderr).into_owned();
    assert!(said.contains("not carried"), "{said}");
    assert!(said.contains("seat.local"), "names the file: {said}");
    assert!(
        said.contains(w1tree.to_str().unwrap()),
        "names the folder: {said}"
    );
    assert_eq!(
        std::fs::read(w1tree.join("seat.local")).unwrap(),
        b"old seat\n",
        "the old seat keeps its ignored files"
    );
    assert!(
        !w2tree.join("seat.local").exists(),
        "ignored files never travel"
    );
    assert!(
        git(&w2tree, &["log", "--format=%s"]).contains("ignore seat files"),
        "the committed ignore rule travels in the branch"
    );
    let JsonValue::Object(carried) = rig.carried_work(&task) else {
        panic!("carriedWork is recorded");
    };
    assert_eq!(carried.get("state"), Some(&text("carried")), "{carried:?}");
    assert_eq!(carried.get("ignoredTotal"), Some(&number(1)), "{carried:?}");
    match carried.get("ignoredNames") {
        Some(JsonValue::Array(names)) => assert!(
            names.iter().any(|name| name == &text("seat.local")),
            "{carried:?}"
        ),
        other => panic!("ignored names are recorded: {other:?}"),
    }
}

/// A chain of hand-overs never drops the first link: with committed
/// and unfinished work at every seat, the third seat's tree holds all
/// of it at its first turn — because it is all in the branch.
#[test]
fn real_iso_handwork_handover_chain_carries_everything_to_third_seat() {
    let rig = Rig::new("chain");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w3 = rig.spawn_seat("w3", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let w2tree = rig.seat_worktree(&w2);
    let w3tree = rig.seat_worktree(&w3);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    for tree in [&w1tree, &w2tree] {
        git(tree, &["config", "user.email", "handwork@example.invalid"]);
        git(tree, &["config", "user.name", "handwork"]);
        git(tree, &["config", "commit.gpgsign", "false"]);
    }
    // The first seat leaves a commit and an uncommitted file.
    std::fs::write(w1tree.join("README.md"), "base\nrepair one\n").unwrap();
    git(&w1tree, &["commit", "-qam", "repair one"]);
    std::fs::write(w1tree.join("notes.txt"), "half one\n").unwrap();
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    assert_eq!(git(&w2tree, &["status", "--porcelain"]), "");
    // The second seat adds its own commit and file on top, then hands on.
    std::fs::write(w2tree.join("README.md"), "base\nrepair one\nrepair two\n").unwrap();
    git(&w2tree, &["commit", "-qam", "repair two"]);
    std::fs::write(w2tree.join("notes-two.txt"), "half two\n").unwrap();
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w3,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    let said = String::from_utf8_lossy(&handed.stderr).into_owned();
    assert!(
        said.contains(&format!("Work of {w2} is in your branch: 4 commit(s)")),
        "the word counts every link: {said}"
    );
    // The third seat's first turn starts on all of it.
    rig.ask(&w3, &task);
    assert_eq!(
        std::fs::read_to_string(w3tree.join("notes.txt")).unwrap(),
        "half one\n",
        "the first file is there"
    );
    assert_eq!(
        std::fs::read_to_string(w3tree.join("notes-two.txt")).unwrap(),
        "half two\n",
        "the second file is there"
    );
    assert_eq!(
        std::fs::read_to_string(w3tree.join("README.md")).unwrap(),
        "base\nrepair one\nrepair two\n",
        "both repairs are there"
    );
    let log = git(&w3tree, &["log", "--format=%s"]);
    for subject in [
        "repair one".to_string(),
        format!("unfinished work of {w1}"),
        "repair two".to_string(),
        format!("unfinished work of {w2}"),
    ] {
        assert!(
            log.lines().any(|line| line == subject),
            "the branch shows {subject}: {log}"
        );
    }
    assert_eq!(git(&w3tree, &["status", "--porcelain"]), "");
    // Both old folders stay as they were.
    assert_eq!(
        std::fs::read_to_string(w1tree.join("notes.txt")).unwrap(),
        "half one\n"
    );
    assert_eq!(
        std::fs::read_to_string(w2tree.join("notes-two.txt")).unwrap(),
        "half two\n"
    );
    let JsonValue::Object(carried) = rig.carried_work(&task) else {
        panic!("carriedWork is recorded");
    };
    assert_eq!(carried.get("state"), Some(&text("carried")), "{carried:?}");
    assert_eq!(carried.get("from"), Some(&text(&w2)), "{carried:?}");
    assert_eq!(carried.get("to"), Some(&text(&w3)), "{carried:?}");
    assert_eq!(carried.get("commits"), Some(&number(4)), "{carried:?}");
}

/// Every refused retry names its way on: the worker re-asks, the
/// reviewer re-assigns, the question is re-sent by its id, a running
/// turn waits, and delivered work must not run again.
#[test]
fn real_iso_handwork_retry_names_the_way_on() {
    let rig = Rig::new("retry");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    let assign = rig.assign_message(&task, &w1);
    let leader_actor = format!("agent:{}", rig.leader);
    let shape = |kind: &str, to: &str, task_id: Option<&str>| {
        let mut services = compose(&rig.data);
        let state = &services.state_inputs().unwrap().state;
        let project = state.project_store(PROJECT).unwrap();
        project
            .update("messages", &assign, None, &mut |row| {
                row.fields.insert("type".into(), text(kind));
                row.fields.insert("to".into(), text(to));
                row.fields
                    .insert("delivery_state".into(), text("ACKNOWLEDGED"));
                row.fields.insert("outcome".into(), text("done"));
                match task_id {
                    Some(id) => {
                        row.fields.insert("task_id".into(), text(id));
                    }
                    None => {
                        row.fields.remove("task_id");
                    }
                }
                Ok(Some(row.clone()))
            })
            .unwrap();
        close(&mut services);
    };
    let retry_err = || {
        let retried = rig.call_as(
            &["message", "retry", &assign],
            &leader_actor,
            Duration::from_secs(30),
        );
        assert!(!retried.status.success(), "retry refuses: {retried:?}");
        String::from_utf8_lossy(&retried.stderr).into_owned()
    };

    shape("TASK_ASSIGN", &w1, Some(&task));
    let refused = retry_err();
    assert!(
        refused.contains(&format!("wefton agent ask --agent {w1} --task {task}")),
        "worker: {refused}"
    );

    shape("REVIEW_REQUEST", &w2, Some(&task));
    let refused = retry_err();
    assert!(
        refused.contains(&format!("wefton review assign {task} --reviewer {w2}")),
        "reviewer: {refused}"
    );

    shape("QUESTION", &w1, Some(&task));
    let refused = retry_err();
    assert!(
        refused.contains(&format!("wefton message resend --id {assign}")),
        "question with task is re-sent by id: {refused}"
    );

    shape("QUESTION", &w2, None);
    let refused = retry_err();
    assert!(
        refused.contains(&format!("wefton message resend --id {assign}")),
        "taskless question is re-sent by id: {refused}"
    );

    // A running turn must not be repeated: wait for it instead.
    shape("TASK_ASSIGN", &w1, Some(&task));
    let mut services = compose(&rig.data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    project
        .update("agents", &w1, None, &mut |row| {
            row.fields.insert(
                "currentTurn".into(),
                object([("messageId", text("m_live"))]),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
    let refused = retry_err();
    assert!(refused.contains("still has a running turn"), "{refused}");
    assert!(refused.contains("wefton wait"), "{refused}");
    let mut services = compose(&rig.data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    project
        .update("agents", &w1, None, &mut |row| {
            row.fields.remove("currentTurn");
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);

    // Delivered work must not run again: look, don't repeat.
    let mut services = compose(&rig.data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    project
        .update("tasks", &task, None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
    let refused = retry_err();
    assert!(refused.contains("already stands at REPORTED"), "{refused}");
    assert!(
        refused.contains(&format!("wefton task show {task}")),
        "{refused}"
    );
}

/// `message resend --id` drives the same question again: its full
/// text, its type, with an answer wanted. A message still in flight
/// waits instead, and an open successor refuses rather than
/// duplicating the question.
#[test]
fn real_iso_handwork_message_resend_redrives_the_same_question() {
    let rig = Rig::new("resend");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    let assign = rig.assign_message(&task, &w1);
    let leader_actor = format!("agent:{}", rig.leader);
    shape_question(
        &rig.data,
        &assign,
        Some(&task),
        "are the green tests still green?",
    );
    let resend = |id: &str| {
        rig.call_as(
            &["message", "resend", "--id", id, "--project", PROJECT],
            &leader_actor,
            Duration::from_secs(30),
        )
    };
    let sent = resend(&assign);
    assert!(sent.status.success(), "{sent:?}");
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&sent.stdout)).unwrap();
    let new_id = value
        .get("messageId")
        .and_then(|id| id.as_str())
        .unwrap()
        .to_string();
    assert_ne!(new_id, assign);
    assert_eq!(
        value.get("resentFrom").and_then(|id| id.as_str()),
        Some(assign.as_str())
    );
    // The new row carries the same question, wanting an answer.
    let mut services = compose(&rig.data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let row = project.get("messages", &new_id).unwrap().unwrap();
    assert_eq!(row.fields.get("type"), Some(&text("QUESTION")));
    assert_eq!(row.fields.get("to"), Some(&text(&w1)));
    assert_eq!(
        row.fields.get("body").and_then(|body| match body {
            JsonValue::Object(body) => body.get("text").cloned(),
            _ => None,
        }),
        Some(text("are the green tests still green?")),
        "the full text travels"
    );
    assert_eq!(
        row.fields.get("response_required"),
        Some(&JsonValue::Bool(true)),
        "an answer is wanted"
    );
    assert_eq!(
        row.fields.get("correlation_id"),
        Some(&text(&assign)),
        "correlated to the first send"
    );
    let first = project.get("messages", &assign).unwrap().unwrap();
    assert_eq!(
        first.fields.get("resentAs"),
        Some(&text(&new_id)),
        "the first send names its successor"
    );
    close(&mut services);
    // The successor is still open: re-sending again refuses rather
    // than duplicating the question.
    let dup = resend(&assign);
    assert!(!dup.status.success(), "duplicate resend refuses");
    let err = String::from_utf8_lossy(&dup.stderr).into_owned();
    assert!(err.contains("already re-sent"), "{err}");
    assert!(err.contains(&new_id), "{err}");
    // A message still in flight waits instead of re-sending.
    let task2 = rig.create_task("second");
    rig.ask(&w1, &task2);
    let assign2 = rig.assign_message(&task2, &w1);
    shape_question(&rig.data, &assign2, Some(&task2), "is the runner up?");
    let mut services = compose(&rig.data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    project
        .update("messages", &assign2, None, &mut |row| {
            row.fields.insert("delivery_state".into(), text("ROUTED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
    let flying = resend(&assign2);
    assert!(!flying.status.success(), "in-flight resend refuses");
    let err = String::from_utf8_lossy(&flying.stderr).into_owned();
    assert!(err.contains("still in flight"), "{err}");
    // A taskless question re-sends the same way.
    let mut services = compose(&rig.data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    project
        .update("messages", &assign2, None, &mut |row| {
            row.fields.insert("delivery_state".into(), text("FAILED"));
            row.fields.remove("task_id");
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
    let sent = resend(&assign2);
    assert!(sent.status.success(), "{sent:?}");
}

/// Shape a request into a failed question with a text body.
fn shape_question(data: &Path, id: &str, task_id: Option<&str>, body: &str) {
    let mut services = compose(data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    project
        .update("messages", id, None, &mut |row| {
            row.fields.insert("type".into(), text("QUESTION"));
            row.fields.insert("delivery_state".into(), text("FAILED"));
            row.fields.insert(
                "body".into(),
                JsonValue::Object(BTreeMap::from([("text".to_string(), text(body))])),
            );
            match task_id {
                Some(id) => {
                    row.fields.insert("task_id".into(), text(id));
                }
                None => {
                    row.fields.remove("task_id");
                }
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
}

/// Secret-looking files are never committed, only named: the
/// unfinished commit holds the plain work, and the word and the
/// record name what stayed behind.
#[test]
fn real_iso_handwork_handover_never_commits_secrets() {
    let rig = Rig::new("secrets");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let w2tree = rig.seat_worktree(&w2);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    std::fs::write(w1tree.join("notes.txt"), "half\n").unwrap();
    // Obviously fake placeholders: never real credentials.
    std::fs::write(w1tree.join(".env"), "FAKE_KEY=for-tests-only\n").unwrap();
    std::fs::write(w1tree.join("deploy-key.pem"), "FAKE-PEM-BYTES\n").unwrap();
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    let said = String::from_utf8_lossy(&handed.stderr).into_owned();
    assert!(said.contains("NOT carried"), "{said}");
    assert!(said.contains(".env"), "{said}");
    assert!(said.contains("deploy-key.pem"), "{said}");
    let tip = git(&w2tree, &["rev-parse", "HEAD"]);
    let tree = git(&w2tree, &["ls-tree", "-r", "--name-only", &tip]);
    assert!(tree.lines().any(|line| line == "notes.txt"), "{tree}");
    assert!(!tree.contains(".env"), "no secret in the commit: {tree}");
    assert!(!tree.contains("deploy-key.pem"), "{tree}");
    assert!(!w2tree.join(".env").exists());
    assert!(!w2tree.join("deploy-key.pem").exists());
    let JsonValue::Object(carried) = rig.carried_work(&task) else {
        panic!("carriedWork is recorded");
    };
    assert_eq!(carried.get("secretTotal"), Some(&number(2)), "{carried:?}");
}

/// A merge under way is carried as the worktree lies, and named in
/// one line: the commit holds the files, the note the circumstance.
#[test]
fn real_iso_handwork_handover_names_merge_state_in_one_line() {
    let rig = Rig::new("merge");
    let w1 = rig.spawn_seat("w1", &rig.runtime_fail);
    let w2 = rig.spawn_seat("w2", &rig.runtime_echo);
    let w1tree = rig.seat_worktree(&w1);
    let w2tree = rig.seat_worktree(&w2);
    let task = rig.create_task("");
    rig.ask(&w1, &task);
    git(
        &w1tree,
        &["config", "user.email", "handwork@example.invalid"],
    );
    git(&w1tree, &["config", "user.name", "handwork"]);
    git(&w1tree, &["config", "commit.gpgsign", "false"]);
    // A genuine merge conflict, left unresolved on disk.
    git(&w1tree, &["checkout", "-qb", "side"]);
    std::fs::write(w1tree.join("README.md"), "base\nside line\n").unwrap();
    git(&w1tree, &["commit", "-qam", "side work"]);
    git(&w1tree, &["checkout", "-q", "-"]);
    std::fs::write(w1tree.join("README.md"), "base\nmain line\n").unwrap();
    git(&w1tree, &["commit", "-qam", "main work"]);
    let merged = std::process::Command::new("git")
        .current_dir(&w1tree)
        .args(["merge", "--no-commit", "side"])
        .output()
        .unwrap();
    assert!(!merged.status.success(), "the merge conflicts");
    assert!(w1tree.join(".git").join("MERGE_HEAD").is_file());
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &w2,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "{handed:?}");
    let said = String::from_utf8_lossy(&handed.stderr).into_owned();
    assert!(said.contains("merge is under way"), "{said}");
    // Carried is what lies on disk: the conflict markers travel.
    let readme = std::fs::read_to_string(w2tree.join("README.md")).unwrap();
    assert!(readme.contains("<<<<<<<"), "{readme}");
    let JsonValue::Object(carried) = rig.carried_work(&task) else {
        panic!("carriedWork is recorded");
    };
    match carried.get("stateNote") {
        Some(JsonValue::String(note)) => assert!(note.contains("merge is under way"), "{note}"),
        other => panic!("the state note is recorded: {other:?}"),
    }
}

#[test]
fn real_iso_handwork_file_replaced_by_directory_survives_handover() {
    let rig = Rig::new("file-to-dir");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let from = rig.seat_worktree(&old);
    let to = rig.seat_worktree(&new);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    git(&from, &["config", "user.email", "handwork@example.invalid"]);
    git(&from, &["config", "user.name", "handwork"]);
    git(&from, &["config", "commit.gpgsign", "false"]);
    std::fs::write(from.join("switch"), b"old\n").unwrap();
    std::fs::create_dir(from.join("reverse")).unwrap();
    std::fs::write(from.join("reverse/old.txt"), b"old\n").unwrap();
    git(&from, &["add", "switch", "reverse"]);
    git(&from, &["commit", "-qm", "add switch"]);
    std::fs::remove_file(from.join("switch")).unwrap();
    std::fs::create_dir(from.join("switch")).unwrap();
    std::fs::write(from.join("switch/new.bin"), [0, 1, 2, 255]).unwrap();
    std::fs::remove_dir_all(from.join("reverse")).unwrap();
    std::fs::write(from.join("reverse"), b"new file\n").unwrap();
    std::fs::write(from.join("staged"), b"staged file\n").unwrap();
    git(&from, &["add", "staged"]);
    std::fs::remove_file(from.join("staged")).unwrap();
    std::fs::create_dir(from.join("staged")).unwrap();
    std::fs::write(from.join("staged/child"), b"staged directory\n").unwrap();
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &new,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "handover failed: {handed:?}");
    assert_eq!(
        std::fs::read(to.join("switch/new.bin")).unwrap(),
        [0, 1, 2, 255]
    );
    assert_eq!(std::fs::read(to.join("reverse")).unwrap(), b"new file\n");
    assert_eq!(
        std::fs::read(to.join("staged/child")).unwrap(),
        b"staged directory\n"
    );
    assert_eq!(git(&to, &["status", "--porcelain"]), "");
}

/// A worktree's truth — relative path to bytes, without `.git` —
/// for byte-for-byte seat compares.
fn tree_bytes(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().into_string().unwrap();
            if dir == root && name == ".git" {
                continue;
            }
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_string();
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// The reviewer's instruction: the assigned review request's text,
/// read by its message id.
fn review_request_text(rig: &Rig, request: &str) -> String {
    let mut services = compose(&rig.data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let found = project
        .get("messages", request)
        .unwrap()
        .unwrap_or_else(|| panic!("no review request {request}"));
    let body = match found.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("text") {
            Some(JsonValue::String(text)) => text.clone(),
            other => panic!("review request has no text: {other:?}"),
        },
        other => panic!("review request has no body: {other:?}"),
    };
    close(&mut services);
    body
}

/// One task-row number, read live.
fn task_number(data: &Path, task: &str, key: &str) -> u64 {
    let mut services = compose(data);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let row = project.get("tasks", task).unwrap().unwrap();
    let field = match row.fields.get(key) {
        Some(JsonValue::Number(number)) => number.as_u64().unwrap(),
        other => panic!("task {task} field {key}: {other:?}"),
    };
    close(&mut services);
    field
}

/// The seat reports its work DONE through the installed command.
fn report_done(rig: &Rig, worker: &str, task: &str) {
    let epoch = task_number(&rig.data, task, "ownerEpoch").to_string();
    let reported = rig.call_as(
        &[
            "task",
            "report",
            task,
            "--summary",
            "done: the task work is complete and committed",
            "--project",
            PROJECT,
            "--owner-epoch",
            &epoch,
        ],
        &format!("agent:{worker}"),
        Duration::from_secs(90),
    );
    assert!(reported.status.success(), "report DONE: {reported:?}");
}

/// Review through the installed command; returns the assign JSON.
fn review_assign(rig: &Rig, task: &str, reviewer: &str) -> Value {
    // One vendor family in the rig: allow same-vendor review.
    let allowed = rig.call(
        &[
            "settings",
            "set",
            "review.diversity",
            "prefer",
            "--project",
            PROJECT,
        ],
        Duration::from_secs(90),
    );
    assert!(
        allowed.status.success(),
        "allow same-vendor review: {allowed:?}"
    );
    rig.run(&[
        "review",
        "assign",
        task,
        "--project",
        PROJECT,
        "--reviewer",
        reviewer,
    ])
}

/// A PASS verdict through the installed command.
fn review_pass(rig: &Rig, task: &str, reviewer: &str, request: &str) {
    let signer = format!("agent:{reviewer}");
    let recorded = rig.call_raw(
        &[
            "review",
            "record",
            task,
            "--project",
            PROJECT,
            "--actor",
            &signer,
            "--reviewer",
            reviewer,
            "--verdict",
            "PASS",
            "--request",
            request,
            "--summary",
            "reviewed the whole range; task work only",
        ],
        Duration::from_secs(90),
    );
    assert!(recorded.status.success(), "record PASS: {recorded:?}");
}

/// Promotion through the installed command.
fn promote(rig: &Rig, task: &str, expect_main: &str) {
    let promoted = rig.call(
        &[
            "review",
            "promote",
            "--task",
            task,
            "--project",
            PROJECT,
            "--expect-main",
            expect_main,
        ],
        Duration::from_secs(90),
    );
    assert!(promoted.status.success(), "promote: {promoted:?}");
}

/// After the project's main advances, a fresh seat stands on it,
/// and the hand-over still carries the half work to it. The task's
/// base stays the old one.
#[test]
fn real_iso_handwork_handover_after_main_moves_keeps_work() {
    let rig = Rig::new("main-moves");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    let old_base = task_field(&rig.data, &task, "assignedBase");
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    std::fs::write(rig.repo.join("elsewhere.txt"), b"new main\n").unwrap();
    git(&rig.repo, &["add", "elsewhere.txt"]);
    git(&rig.repo, &["commit", "-qm", "main advanced"]);
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let to = rig.seat_worktree(&new);
    assert_eq!(
        git(&to, &["rev-parse", "HEAD"]),
        git(&rig.repo, &["rev-parse", "HEAD"])
    );
    // An unrelated scratch file of the new seat survives the take-over.
    std::fs::write(to.join("scratch.txt"), b"scratch\n").unwrap();
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &new,
        ],
        Duration::from_secs(90),
    );
    assert!(
        handed.status.success(),
        "handover after main advances: {handed:?}"
    );
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&handed.stdout),
        String::from_utf8_lossy(&handed.stderr)
    );
    assert!(
        said.contains("scratch.txt") && said.contains("stay as they are"),
        "the answer names the kept file in one line: {said}"
    );
    assert_eq!(std::fs::read(to.join("half.txt")).unwrap(), b"half\n");
    assert_eq!(std::fs::read(to.join("scratch.txt")).unwrap(), b"scratch\n");
    assert_eq!(
        task_field(&rig.data, &task, "assignedBase"),
        old_base,
        "the task's base stays the old one"
    );
    assert_eq!(
        git(&to, &["log", "-1", "--format=%s"]),
        format!("unfinished work of {old}")
    );
}

/// Main advances twice while the old seat holds work, one file changed
/// by both sides; then the worker takes main in, and review and
/// promotion see only the task's work — never the other merge
/// backwards — and the live main is preserved.
#[test]
fn real_iso_handwork_handover_main_moved_twice_shared_file_review_promote() {
    let rig = Rig::new("main-twice");
    // A file both sides will change exists at the base.
    std::fs::write(rig.repo.join("shared.txt"), b"base\n").unwrap();
    git(&rig.repo, &["add", "shared.txt"]);
    git(&rig.repo, &["commit", "-qm", "base shared"]);
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    let old_base = task_field(&rig.data, &task, "assignedBase");
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    std::fs::write(from.join("shared.txt"), b"task\n").unwrap();
    std::fs::write(rig.repo.join("elsewhere.txt"), b"new main\n").unwrap();
    git(&rig.repo, &["add", "elsewhere.txt"]);
    git(&rig.repo, &["commit", "-qm", "main one"]);
    std::fs::write(rig.repo.join("shared.txt"), b"main\n").unwrap();
    git(&rig.repo, &["add", "shared.txt"]);
    git(&rig.repo, &["commit", "-qm", "main two"]);
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let to = rig.seat_worktree(&new);
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &new,
        ],
        Duration::from_secs(90),
    );
    assert!(
        handed.status.success(),
        "handover after two moves: {handed:?}"
    );
    // The carried work wins in the branch; main is taken in later.
    assert_eq!(std::fs::read(to.join("half.txt")).unwrap(), b"half\n");
    assert_eq!(std::fs::read(to.join("shared.txt")).unwrap(), b"task\n");
    assert!(
        !to.join("elsewhere.txt").exists(),
        "main is not taken in by the hand-over"
    );
    assert_eq!(
        task_field(&rig.data, &task, "assignedBase"),
        old_base,
        "the task's base stays the old one"
    );
    // The worker takes the new main in before the review, as always.
    git(&to, &["config", "user.email", "handwork@example.invalid"]);
    git(&to, &["config", "user.name", "handwork"]);
    git(&to, &["config", "commit.gpgsign", "false"]);
    let repo_str = rig.repo.to_str().unwrap().to_string();
    git(&to, &["fetch", repo_str.as_str(), "main"]);
    let merged = std::process::Command::new("git")
        .args(["merge", "--no-edit", "FETCH_HEAD"])
        .current_dir(&to)
        .output()
        .expect("git runs");
    assert!(
        !merged.status.success(),
        "both sides changed shared.txt, so the merge conflicts"
    );
    std::fs::write(to.join("shared.txt"), b"merged task+main\n").unwrap();
    git(&to, &["add", "shared.txt"]);
    git(&to, &["commit", "-qm", "take in main"]);
    report_done(&rig, &new, &task);
    let reviewer = "agent_00000000000000000000000000000044".to_string();
    rig.seed_reviewer(&reviewer);
    let assigned = review_assign(&rig, &task, &reviewer);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let text = review_request_text(&rig, request);
    assert!(
        text.contains("taken over half done")
            && text.contains(&format!("unfinished work of {old}")),
        "the reviewer is told of the half-done take-over: {text}"
    );
    // The reviewer's copy holds main forward, never backwards.
    let copy = PathBuf::from(assigned["reviewCopy"]["dir"].as_str().unwrap());
    assert_eq!(
        std::fs::read(copy.join("elsewhere.txt")).unwrap(),
        b"new main\n"
    );
    assert_eq!(
        std::fs::read(copy.join("shared.txt")).unwrap(),
        b"merged task+main\n"
    );
    assert_eq!(std::fs::read(copy.join("half.txt")).unwrap(), b"half\n");
    review_pass(&rig, &task, &reviewer, request);
    let main_before = git(&rig.repo, &["rev-parse", "HEAD"]);
    promote(&rig, &task, &main_before);
    let tip = task_field(&rig.data, &task, "tip");
    assert_eq!(git(&rig.repo, &["rev-parse", "HEAD"]), tip);
    assert_eq!(std::fs::read(rig.repo.join("half.txt")).unwrap(), b"half\n");
    assert_eq!(
        std::fs::read(rig.repo.join("elsewhere.txt")).unwrap(),
        b"new main\n",
        "the live main is preserved"
    );
    // The reviewer's own difference, recomputed: nothing of main is
    // ever deleted backwards.
    let diff = git(
        &rig.repo,
        &["diff", "--name-status", &old_base, "HEAD", "--"],
    );
    assert!(
        !diff.lines().any(|line| line.starts_with('D')),
        "no deletion of main backwards: {diff}"
    );
    for want in ["half.txt", "shared.txt", "elsewhere.txt"] {
        assert!(diff.contains(want), "the work and main forward: {diff}");
    }
}

/// A new seat with one own commit refuses: what it is (the commit)
/// and the one way back, which the test then follows to green.
#[test]
fn real_iso_handwork_handover_new_seat_own_commit_refuses() {
    let rig = Rig::new("own commit");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    std::fs::write(rig.repo.join("elsewhere.txt"), b"new main\n").unwrap();
    git(&rig.repo, &["add", "elsewhere.txt"]);
    git(&rig.repo, &["commit", "-qm", "main advanced"]);
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let to = rig.seat_worktree(&new);
    git(&to, &["config", "user.email", "handwork@example.invalid"]);
    git(&to, &["config", "user.name", "handwork"]);
    git(&to, &["config", "commit.gpgsign", "false"]);
    std::fs::write(to.join("mine.txt"), b"mine\n").unwrap();
    git(&to, &["add", "mine.txt"]);
    git(&to, &["commit", "-qm", "my own work"]);
    let own_head = git(&to, &["rev-parse", "HEAD"]);
    let hand_over = || {
        rig.call(
            &[
                "task",
                "hand-over",
                &task,
                "--project",
                PROJECT,
                "--agent",
                &new,
            ],
            Duration::from_secs(90),
        )
    };
    let refused = hand_over();
    assert!(
        !refused.status.success(),
        "an own commit refuses: {refused:?}"
    );
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        said.contains("my own work"),
        "the refusal names the own commit: {said}"
    );
    assert!(
        said.contains("branch kept-work")
            && said.contains("checkout --detach --no-overwrite-ignore"),
        "the refusal names the way back: {said}"
    );
    assert_eq!(
        task_field(&rig.data, &task, "assignee"),
        old,
        "the task stays with the old seat"
    );
    assert_eq!(
        git(&to, &["rev-parse", "HEAD"]),
        own_head,
        "the new branch is untouched"
    );
    // Run the exact printed way back, then re-run the hand-over.
    let stderr = String::from_utf8_lossy(&refused.stderr);
    let commands: Vec<_> = stderr.split('`').collect();
    for command in [commands[1], commands[3]] {
        let recovered = std::process::Command::new("sh")
            .args(["-c", command])
            .output()
            .unwrap();
        assert!(recovered.status.success(), "{recovered:?}");
    }
    let handed = hand_over();
    assert!(handed.status.success(), "after the way back: {handed:?}");
    assert_eq!(std::fs::read(to.join("half.txt")).unwrap(), b"half\n");
    assert_eq!(
        git(&to, &["show", "kept-work:mine.txt"]).trim(),
        "mine",
        "the kept-aside work is intact"
    );
}

/// A new seat with an own untracked file where carried work lands
/// refuses naming it; aside and re-run, it lands.
#[test]
fn real_iso_handwork_handover_new_seat_own_untracked_file_refuses() {
    let rig = Rig::new("own-untracked");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    std::fs::write(from.join("clash.txt"), b"carried\n").unwrap();
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let to = rig.seat_worktree(&new);
    let new_head = git(&to, &["rev-parse", "HEAD"]);
    std::fs::write(to.join("clash.txt"), b"mine\n").unwrap();
    let hand_over = || {
        rig.call(
            &[
                "task",
                "hand-over",
                &task,
                "--project",
                PROJECT,
                "--agent",
                &new,
            ],
            Duration::from_secs(90),
        )
    };
    let refused = hand_over();
    assert!(
        !refused.status.success(),
        "a clashing untracked file refuses: {refused:?}"
    );
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        said.contains("clash.txt"),
        "the refusal names the file: {said}"
    );
    assert_eq!(
        task_field(&rig.data, &task, "assignee"),
        old,
        "the task stays with the old seat"
    );
    assert_eq!(
        git(&to, &["rev-parse", "HEAD"]),
        new_head,
        "the new branch is untouched"
    );
    std::fs::remove_file(to.join("clash.txt")).unwrap();
    let handed = hand_over();
    assert!(handed.status.success(), "after moving aside: {handed:?}");
    assert_eq!(std::fs::read(to.join("clash.txt")).unwrap(), b"carried\n");
}

/// Two hand-overs of one task at the same time: both read before
/// either writes, exactly one wins, the other gets a clear refusal
/// naming the rival, nothing of either is lost.
#[test]
fn real_iso_handwork_two_handovers_at_once_exactly_one_wins() {
    let rig = Rig::new("at-once");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    std::fs::write(from.join("big.bin"), vec![0xAB; 2 * 1024 * 1024]).unwrap();
    let before_old = git(&from, &["status", "--porcelain"]);
    let bee = rig.spawn_seat("bee", &rig.runtime_echo);
    let cee = rig.spawn_seat("cee", &rig.runtime_echo);
    let btree = rig.seat_worktree(&bee);
    let ctree = rig.seat_worktree(&cee);
    let bmain = git(&btree, &["rev-parse", "HEAD"]);
    let cmain = git(&ctree, &["rev-parse", "HEAD"]);
    // Both start on the same breath, so both race for the task's
    // lock: only the lock decides, the loser prints one sentence.
    let barrier = std::sync::Barrier::new(2);
    let (bee_out, cee_out) = std::thread::scope(|scope| {
        let bee_done = scope.spawn(|| {
            barrier.wait();
            rig.call(
                &[
                    "task",
                    "hand-over",
                    &task,
                    "--project",
                    PROJECT,
                    "--agent",
                    &bee,
                ],
                Duration::from_secs(120),
            )
        });
        let cee_done = scope.spawn(|| {
            barrier.wait();
            rig.call(
                &[
                    "task",
                    "hand-over",
                    &task,
                    "--project",
                    PROJECT,
                    "--agent",
                    &cee,
                ],
                Duration::from_secs(120),
            )
        });
        (bee_done.join().unwrap(), cee_done.join().unwrap())
    });
    assert_ne!(
        bee_out.status.success(),
        cee_out.status.success(),
        "exactly one wins: bee={bee_out:?} cee={cee_out:?}"
    );
    let (winner, winner_tree, loser_out, loser_tree, loser_main) = if bee_out.status.success() {
        (&bee, &btree, &cee_out, &ctree, &cmain)
    } else {
        (&cee, &ctree, &bee_out, &btree, &bmain)
    };
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&loser_out.stdout),
        String::from_utf8_lossy(&loser_out.stderr)
    );
    assert!(
        said.contains("another hand-over of this task is at work since")
            && said.contains("run the same command again when it is done"),
        "the loser prints the one sentence: {said}"
    );
    assert_eq!(
        std::fs::read(winner_tree.join("half.txt")).unwrap(),
        b"half\n",
        "the winner holds all work"
    );
    assert_eq!(
        std::fs::read(winner_tree.join("big.bin")).unwrap().len(),
        2 * 1024 * 1024
    );
    assert_eq!(
        git(loser_tree, &["rev-parse", "HEAD"]),
        *loser_main,
        "the loser's folder is untouched"
    );
    assert_eq!(task_field(&rig.data, &task, "assignee"), *winner);
    let JsonValue::Object(record) = rig.carried_work(&task) else {
        panic!("the final record stands");
    };
    assert_eq!(record.get("state"), Some(&text("carried")), "{record:?}");
    assert_eq!(record.get("to"), Some(&text(winner)), "{record:?}");
    assert_eq!(
        git(&from, &["status", "--porcelain"]),
        before_old,
        "the old folder is intact"
    );
}

/// What counts as "main" is the configured main branch, never the
/// project folder's HEAD: HEAD fell behind while main advanced, and
/// a seat on the configured main still takes the hand-over. Seven
/// colliding-with-nothing scratch files stay, named five then the
/// count.
#[test]
fn real_iso_handwork_configured_main_older_project_head_proceeds() {
    let rig = Rig::new("main-stale-head");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    std::fs::write(rig.repo.join("elsewhere.txt"), b"new main\n").unwrap();
    git(&rig.repo, &["add", "elsewhere.txt"]);
    git(&rig.repo, &["commit", "-qm", "main advanced"]);
    let main = git(&rig.repo, &["rev-parse", "HEAD"]);
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let to = rig.seat_worktree(&new);
    assert_eq!(
        git(&to, &["rev-parse", "HEAD"]),
        main,
        "the new seat stands on the configured main"
    );
    for n in 0..7 {
        std::fs::write(to.join(format!("scratch{n}.txt")), b"scratch\n").unwrap();
    }
    // The project folder's HEAD falls behind the configured main.
    let behind = git(&rig.repo, &["rev-parse", "HEAD~1"]);
    git(&rig.repo, &["checkout", "-q", "--detach", &behind]);
    assert_eq!(git(&rig.repo, &["rev-parse", "HEAD"]), behind);
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &new,
        ],
        Duration::from_secs(90),
    );
    assert!(
        handed.status.success(),
        "a seat on the configured main proceeds: {handed:?}"
    );
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&handed.stdout),
        String::from_utf8_lossy(&handed.stderr)
    );
    assert!(
        said.contains("stay as they are") && said.contains("and 2 more"),
        "the answer names the kept files, five then the count: {said}"
    );
    assert_eq!(std::fs::read(to.join("half.txt")).unwrap(), b"half\n");
    for n in 0..7 {
        assert_eq!(
            std::fs::read(to.join(format!("scratch{n}.txt"))).unwrap(),
            b"scratch\n",
            "scratch{n}.txt stays"
        );
    }
}

/// The project folder checks out a feature branch that holds the new
/// seat's private commit: the guard still refuses (the configured
/// main is what counts), names the commit and the way back, and the
/// seat's branch stays exactly as it is.
#[test]
fn real_iso_handwork_configured_main_feature_head_keeps_private_commits() {
    let rig = Rig::new("main-feature-head");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let to = rig.seat_worktree(&new);
    git(&to, &["config", "user.email", "handwork@example.invalid"]);
    git(&to, &["config", "user.name", "handwork"]);
    git(&to, &["config", "commit.gpgsign", "false"]);
    std::fs::write(to.join("mine.txt"), b"mine\n").unwrap();
    git(&to, &["add", "mine.txt"]);
    git(&to, &["commit", "-qm", "my private work"]);
    let private = git(&to, &["rev-parse", "HEAD"]);
    let branch = git(&to, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let to_str = to.to_str().unwrap().to_string();
    git(
        &rig.repo,
        &["fetch", "-q", &to_str, "HEAD:refs/heads/feature"],
    );
    git(&rig.repo, &["checkout", "-q", "feature"]);
    assert_eq!(git(&rig.repo, &["rev-parse", "HEAD"]), private);
    let refused = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &new,
        ],
        Duration::from_secs(90),
    );
    assert!(
        !refused.status.success(),
        "private commits refuse: {refused:?}"
    );
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        said.contains("my private work"),
        "the refusal names the own commit: {said}"
    );
    assert!(
        said.contains("branch kept-work")
            && said.contains("checkout --detach --no-overwrite-ignore")
            && !said.contains("reset --hard"),
        "the refusal names the way back: {said}"
    );
    assert_eq!(
        git(&to, &["rev-parse", "HEAD"]),
        private,
        "the seat's branch stays as it is"
    );
    assert_eq!(
        git(&to, &["rev-parse", "--abbrev-ref", "HEAD"]),
        branch,
        "the seat's branch stays as it is"
    );
    assert_eq!(std::fs::read(to.join("mine.txt")).unwrap(), b"mine\n");
    assert_eq!(
        task_field(&rig.data, &task, "assignee"),
        old,
        "the task stays with the old seat"
    );
}

/// Point the project's configured main at another ref, as the
/// `project set-main-branch` command records it (the command itself
/// also retires launch policy, which the hand-over never touches).
fn set_main_ref(data: &Path, main_ref: &str) {
    let mut services = compose(data);
    let state = &services.state_inputs().unwrap().state;
    let store = state.store();
    let row = store.get("projects", PROJECT).unwrap().unwrap();
    let version = row.version;
    store
        .update("projects", PROJECT, Some(version), &mut |current| {
            current.fields.insert("mainRef".into(), text(main_ref));
            Ok(Some(current.clone()))
        })
        .unwrap();
    close(&mut services);
}

/// The configured main is not called "main": the guard resolves it
/// by its configured name and the hand-over proceeds.
#[test]
fn real_iso_handwork_configured_main_renamed_branch() {
    let rig = Rig::new("main-renamed");
    git(&rig.repo, &["branch", "-m", "main", "trunk"]);
    set_main_ref(&rig.data, "refs/heads/trunk");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    std::fs::write(rig.repo.join("elsewhere.txt"), b"new main\n").unwrap();
    git(&rig.repo, &["add", "elsewhere.txt"]);
    git(&rig.repo, &["commit", "-qm", "trunk advanced"]);
    let trunk = git(&rig.repo, &["rev-parse", "trunk"]);
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let to = rig.seat_worktree(&new);
    assert_eq!(
        git(&to, &["rev-parse", "HEAD"]),
        trunk,
        "the new seat stands on the configured trunk"
    );
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &new,
        ],
        Duration::from_secs(90),
    );
    assert!(
        handed.status.success(),
        "handover with a renamed main proceeds: {handed:?}"
    );
    assert_eq!(std::fs::read(to.join("half.txt")).unwrap(), b"half\n");
}

/// Two hand-overs at once, interleaved deterministically: A pauses
/// between EVERY two writes (mark, build, checkout, branch, move,
/// base) while rivals ask. Each time exactly one wins: a rival for
/// ANOTHER seat is refused naming A and changes nothing; a rival for
/// the SAME seat resumes the same hand-over and finishes it; after the
/// release A finishes (or confirms), holding all work whole, while the
/// other seat is untouched. A kill at the same point plus a second run
/// ends whole too.
#[test]
fn real_iso_handwork_two_handovers_stop_at_every_step_one_winner() {
    for step in ["mark", "build", "checkout", "branch", "move", "base"] {
        rivals_while_a_stopped_after(step);
        kill_after_step_then_rerun_finishes(step);
    }
}

/// The one winner stands whole: assignee, final record, branch
/// content, the base put back, and the old folder still holds the
/// work (nothing lost).
#[allow(clippy::too_many_arguments)]
fn assert_winner_whole(
    rig: &Rig,
    task: &str,
    old: &str,
    seat_a: &str,
    folder_a: &Path,
    from: &Path,
    base_before: &str,
    step: &str,
    detail: &str,
) {
    assert_eq!(
        task_field(&rig.data, task, "assignee"),
        seat_a,
        "the winner holds the task after {step} ({detail})"
    );
    let JsonValue::Object(record) = rig.carried_work(task) else {
        panic!("the final record stands after {step} ({detail})");
    };
    assert_eq!(record.get("state"), Some(&text("carried")), "{record:?}");
    assert_eq!(record.get("to"), Some(&text(seat_a)), "{record:?}");
    assert_eq!(record.get("from"), Some(&text(old)), "{record:?}");
    assert_eq!(
        std::fs::read(folder_a.join("half.txt")).unwrap(),
        b"half\n",
        "the winner holds all work after {step} ({detail})"
    );
    assert_eq!(
        task_field(&rig.data, task, "assignedBase"),
        base_before,
        "the base is put back after {step} ({detail})"
    );
    assert_eq!(
        std::fs::read(from.join("half.txt")).unwrap(),
        b"half\n",
        "nothing lost from the old folder after {step} ({detail})"
    );
}

fn rivals_while_a_stopped_after(step: &str) {
    let rig = Rig::new(&format!("race-{step}"));
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    let base_before = task_field(&rig.data, &task, "assignedBase");
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    let seat_a = rig.spawn_seat("seat-a", &rig.runtime_echo);
    let seat_b = rig.spawn_seat("seat-b", &rig.runtime_echo);
    let folder_a = rig.seat_worktree(&seat_a);
    let folder_b = rig.seat_worktree(&seat_b);
    let b_main = git(&folder_b, &["rev-parse", "HEAD"]);
    // A runs in the background and pauses after the step.
    let stop_dir = rig.dir.join(format!("stop-{step}"));
    std::fs::create_dir(&stop_dir).unwrap();
    let stop_str = stop_dir.to_str().unwrap().to_string();
    let args = [
        "task",
        "hand-over",
        task.as_str(),
        "--project",
        PROJECT,
        "--agent",
        seat_a.as_str(),
    ];
    let mut child = rig
        .command_with_env(
            &args,
            &[
                ("WEFTON_HANDOVER_STOP_AFTER", step),
                ("WEFTON_HANDOVER_STOP_DIR", stop_str.as_str()),
            ],
        )
        .spawn()
        .expect("A starts");
    let waiting = stop_dir.join(format!("{step}.waiting"));
    let start = std::time::Instant::now();
    while !waiting.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "A reaches its stop after {step}"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "A pauses, it does not exit"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // The winner's marker, base and branch as B finds them.
    let snapshot_before = (
        task_field(&rig.data, &task, "assignee"),
        task_field(&rig.data, &task, "assignedBase"),
        format!("{:?}", rig.carried_work(&task)),
        git(&folder_a, &["rev-parse", "HEAD"]),
    );
    // B asks now: refused, naming the winner.
    let refused = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &seat_b,
        ],
        Duration::from_secs(90),
    );
    assert!(
        !refused.status.success(),
        "B loses while A stands after {step}: {refused:?}"
    );
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        said.contains("another hand-over of this task is at work since")
            && said.contains("run the same command again when it is done"),
        "the loser's answer is the one sentence after {step}: {said}"
    );
    // No write of the loser changed the winner's marker, base or
    // branch.
    let snapshot_after = (
        task_field(&rig.data, &task, "assignee"),
        task_field(&rig.data, &task, "assignedBase"),
        format!("{:?}", rig.carried_work(&task)),
        git(&folder_a, &["rev-parse", "HEAD"]),
    );
    assert_eq!(
        snapshot_after, snapshot_before,
        "B changed nothing of A after {step}"
    );
    // A rival for the SAME seat is a second hand-over of the same
    // task too: it prints the one sentence while A stands there, and
    // resumes only after A is done.
    let resumed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &seat_a,
        ],
        Duration::from_secs(90),
    );
    assert!(
        !resumed.status.success(),
        "the same-seat rival loses while A stands after {step}: {resumed:?}"
    );
    let said_same = format!(
        "{}\n{}",
        String::from_utf8_lossy(&resumed.stdout),
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert!(
        said_same.contains("another hand-over of this task is at work since")
            && said_same.contains("run the same command again when it is done"),
        "the same-seat loser's answer is the one sentence after {step}: {said_same}"
    );
    // Release A: it finishes the hand-over itself.
    std::fs::write(stop_dir.join(format!("{step}.go")), "go\n").unwrap();
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "A finishes after {step}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "A wins after {step}: {status:?}");
    assert_winner_whole(
        &rig,
        &task,
        &old,
        &seat_a,
        &folder_a,
        &from,
        &base_before,
        step,
        "rivals",
    );
    assert_eq!(
        git(&folder_b, &["rev-parse", "HEAD"]),
        b_main,
        "B's branch is untouched after {step}"
    );
    assert!(
        !folder_b.join("half.txt").exists(),
        "B's folder is untouched after {step}"
    );
    // After A is done, the same hand-over run again confirms it.
    let again = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &seat_a,
        ],
        Duration::from_secs(90),
    );
    assert!(
        again.status.success(),
        "the same-seat re-run confirms after {step}: {again:?}"
    );
}

/// A kill between two writes, then a second run of the same hand-over:
/// the one winner stands whole and nothing is lost.
fn kill_after_step_then_rerun_finishes(step: &str) {
    let rig = Rig::new(&format!("kill-{step}"));
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    let base_before = task_field(&rig.data, &task, "assignedBase");
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    let seat_a = rig.spawn_seat("seat-a", &rig.runtime_echo);
    let folder_a = rig.seat_worktree(&seat_a);
    let killed = rig.call_with_env(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &seat_a,
        ],
        &[("WEFTON_HANDOVER_DIE_AFTER", step)],
        Duration::from_secs(90),
    );
    assert_eq!(
        killed.status.code(),
        Some(97),
        "killed after {step}: {killed:?}"
    );
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &seat_a,
        ],
        Duration::from_secs(90),
    );
    assert!(
        handed.status.success(),
        "the second run finishes after a kill at {step}: {handed:?}"
    );
    assert_winner_whole(
        &rig,
        &task,
        &old,
        &seat_a,
        &folder_a,
        &from,
        &base_before,
        step,
        "kill",
    );
}

/// Three seats, every shape of work: staged, unstaged, renamed,
/// deleted, binary, ignored and secret-looking — byte-for-byte over
/// all three seats, then review and promotion through the installed
/// command. The reviewer is told of both half-done take-overs.
#[test]
fn real_iso_handwork_handover_chain_tree_compare_review_promote() {
    let rig = Rig::new("three-seat");
    let aaa = rig.spawn_seat("aaa", &rig.runtime_fail);
    let fa = rig.seat_worktree(&aaa);
    let task = rig.create_task("");
    rig.ask(&aaa, &task);
    git(&fa, &["config", "user.email", "handwork@example.invalid"]);
    git(&fa, &["config", "user.name", "handwork"]);
    git(&fa, &["config", "commit.gpgsign", "false"]);
    // A's committed prep on the branch, then every uncommitted shape.
    std::fs::write(fa.join("oldname.txt"), b"old\n").unwrap();
    std::fs::write(fa.join("todel.txt"), b"bye\n").unwrap();
    std::fs::write(fa.join(".gitignore"), b"target/\n").unwrap();
    std::fs::write(fa.join("keep.txt"), b"keep\n").unwrap();
    git(&fa, &["add", "-A"]);
    git(&fa, &["commit", "-qm", "prep"]);
    std::fs::write(fa.join("staged.txt"), b"staged\n").unwrap();
    git(&fa, &["add", "staged.txt"]);
    std::fs::write(fa.join("README.md"), b"base\ntask line\n").unwrap();
    git(&fa, &["mv", "oldname.txt", "newname.txt"]);
    std::fs::remove_file(fa.join("todel.txt")).unwrap();
    std::fs::write(fa.join("blob.bin"), [0, 1, 2, 255, 0, 127]).unwrap();
    std::fs::create_dir(fa.join("target")).unwrap();
    std::fs::write(fa.join("target/x.log"), b"ignored\n").unwrap();
    std::fs::write(fa.join(".env"), b"SECRET=abc\n").unwrap();
    let bbb = rig.spawn_seat("bbb", &rig.runtime_echo);
    let fb = rig.seat_worktree(&bbb);
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &bbb,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "hand-over a to b: {handed:?}");
    // B holds every carried byte, and nothing else.
    let bt = tree_bytes(&fb);
    let mut want_b = BTreeMap::from([
        ("README.md".to_string(), b"base\ntask line\n".to_vec()),
        ("keep.txt".to_string(), b"keep\n".to_vec()),
        (".gitignore".to_string(), b"target/\n".to_vec()),
        ("staged.txt".to_string(), b"staged\n".to_vec()),
        ("newname.txt".to_string(), b"old\n".to_vec()),
        ("blob.bin".to_string(), vec![0, 1, 2, 255, 0, 127]),
    ]);
    assert_eq!(bt, want_b, "b's tree is the carried work byte-for-byte");
    assert_eq!(git(&fb, &["status", "--porcelain"]), "");
    let JsonValue::Object(first) = rig.carried_work(&task) else {
        panic!("the first record stands");
    };
    assert_eq!(
        first.get("secretNames"),
        Some(&JsonValue::Array(vec![text(".env")])),
        "{first:?}"
    );
    assert!(
        matches!(first.get("ignoredNames"), Some(JsonValue::Array(names)) if names.iter().any(|name| name == &text("target/"))),
        "ignored stays named: {first:?}"
    );
    // B's own work on top: a commit, an unstaged change, a new file.
    git(&fb, &["config", "user.email", "handwork@example.invalid"]);
    git(&fb, &["config", "user.name", "handwork"]);
    git(&fb, &["config", "commit.gpgsign", "false"]);
    std::fs::write(fb.join("b.txt"), b"b\n").unwrap();
    git(&fb, &["add", "b.txt"]);
    git(&fb, &["commit", "-qm", "b work"]);
    std::fs::write(fb.join("b.txt"), b"b\nmore\n").unwrap();
    std::fs::write(fb.join("b-new.txt"), b"bnew\n").unwrap();
    let ccc = rig.spawn_seat("ccc", &rig.runtime_echo);
    let fc = rig.seat_worktree(&ccc);
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &ccc,
        ],
        Duration::from_secs(90),
    );
    assert!(handed.status.success(), "hand-over b to c: {handed:?}");
    want_b.insert("b.txt".to_string(), b"b\nmore\n".to_vec());
    want_b.insert("b-new.txt".to_string(), b"bnew\n".to_vec());
    assert_eq!(
        tree_bytes(&fc),
        want_b,
        "c's tree holds everything byte-for-byte"
    );
    assert_eq!(git(&fc, &["status", "--porcelain"]), "");
    let log = git(&fc, &["log", "--format=%s"]);
    assert!(
        log.contains(&format!("unfinished work of {aaa}"))
            && log.contains(&format!("unfinished work of {bbb}")),
        "both take-overs stand in the chain: {log}"
    );
    // Review and promotion through the installed command.
    report_done(&rig, &ccc, &task);
    let rrr = "agent_00000000000000000000000000000044".to_string();
    rig.seed_reviewer(&rrr);
    let assigned = review_assign(&rig, &task, &rrr);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let text = review_request_text(&rig, request);
    assert!(
        text.contains("taken over half done")
            && text.contains(&format!("unfinished work of {aaa}, {bbb}")),
        "the reviewer is told of both take-overs: {text}"
    );
    let copy = PathBuf::from(assigned["reviewCopy"]["dir"].as_str().unwrap());
    assert_eq!(std::fs::read(copy.join("b.txt")).unwrap(), b"b\nmore\n");
    assert_eq!(
        std::fs::read(copy.join("blob.bin")).unwrap(),
        [0, 1, 2, 255, 0, 127]
    );
    assert!(
        !copy.join(".env").exists() && !copy.join("target/x.log").exists(),
        "left-behind files stay out of the review"
    );
    review_pass(&rig, &task, &rrr, request);
    let main_before = git(&rig.repo, &["rev-parse", "HEAD"]);
    promote(&rig, &task, &main_before);
    let tip = task_field(&rig.data, &task, "tip");
    assert_eq!(git(&rig.repo, &["rev-parse", "HEAD"]), tip);
    assert_eq!(std::fs::read(rig.repo.join("b.txt")).unwrap(), b"b\nmore\n");
    let main_log = git(&rig.repo, &["log", "--format=%s"]);
    assert!(
        main_log.contains(&format!("unfinished work of {aaa}"))
            && main_log.contains(&format!("unfinished work of {bbb}")),
        "the chain lands on main: {main_log}"
    );
}

/// The loser's one sentence: another hand-over of this task is at
/// work, run the same command again when it is done.
fn assert_busy_sentence(output: &Output, detail: &str) {
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        said.contains("another hand-over of this task is at work since")
            && said.contains("run the same command again when it is done"),
        "the loser prints the one sentence ({detail}): {said}"
    );
}

/// One race of two hand-overs of one task started together: exactly
/// one goes through, the other prints the one sentence, record and
/// branch agree, no file of the person lost.
#[allow(clippy::too_many_arguments)]
fn race_once(
    rig: &Rig,
    task: &str,
    from: &Path,
    seat_x: &str,
    tree_x: &Path,
    head_x: &str,
    x_without: bool,
    seat_y: &str,
    tree_y: &Path,
    head_y: &str,
    y_without: bool,
    detail: &str,
) {
    let args = |seat: &str, without: bool| {
        let mut words = vec![
            "task".to_string(),
            "hand-over".to_string(),
            task.to_string(),
            "--project".to_string(),
            PROJECT.to_string(),
            "--agent".to_string(),
            seat.to_string(),
        ];
        if without {
            words.push("--without-work".to_string());
        }
        words
    };
    let x_words = args(seat_x, x_without);
    let y_words = args(seat_y, y_without);
    let barrier = std::sync::Barrier::new(2);
    let (x_out, y_out) = std::thread::scope(|scope| {
        let x_done = scope.spawn(|| {
            barrier.wait();
            rig.call(
                &x_words.iter().map(String::as_str).collect::<Vec<_>>(),
                Duration::from_secs(120),
            )
        });
        let y_done = scope.spawn(|| {
            barrier.wait();
            rig.call(
                &y_words.iter().map(String::as_str).collect::<Vec<_>>(),
                Duration::from_secs(120),
            )
        });
        (x_done.join().unwrap(), y_done.join().unwrap())
    });
    assert_ne!(
        x_out.status.success(),
        y_out.status.success(),
        "exactly one wins ({detail}): x={x_out:?} y={y_out:?}"
    );
    let (winner, winner_tree, winner_without, loser_out, loser_tree, loser_head) =
        if x_out.status.success() {
            (seat_x, tree_x, x_without, &y_out, tree_y, head_y)
        } else {
            (seat_y, tree_y, y_without, &x_out, tree_x, head_x)
        };
    assert_busy_sentence(loser_out, detail);
    // The lock file stands: one per task in the project's locks folder.
    assert!(
        rig.data
            .join("projects")
            .join(PROJECT)
            .join("locks")
            .join(format!("handover-{task}.lock"))
            .is_file(),
        "the task's lock file stands ({detail})"
    );
    // Record and branch agree on the winner.
    assert_eq!(
        task_field(&rig.data, task, "assignee"),
        winner,
        "assignee ({detail})"
    );
    let JsonValue::Object(record) = rig.carried_work(task) else {
        panic!("the final record stands ({detail})");
    };
    let want = if winner_without { "skipped" } else { "carried" };
    assert_eq!(
        record.get("state"),
        Some(&text(want)),
        "{record:?} ({detail})"
    );
    assert_eq!(
        record.get("to"),
        Some(&text(winner)),
        "{record:?} ({detail})"
    );
    if winner_without {
        assert!(
            !winner_tree.join("half.txt").exists(),
            "a skip carries no files ({detail})"
        );
    } else {
        assert_eq!(
            std::fs::read(winner_tree.join("half.txt")).unwrap(),
            b"half\n",
            "the winner holds all work ({detail})"
        );
    }
    // The loser's side is untouched, the old folder intact.
    if loser_tree != winner_tree {
        assert_eq!(
            git(loser_tree, &["rev-parse", "HEAD"]),
            loser_head,
            "the loser's branch is untouched ({detail})"
        );
        assert!(
            !loser_tree.join("half.txt").exists(),
            "the loser's folder is untouched ({detail})"
        );
    }
    assert_eq!(
        std::fs::read(from.join("half.txt")).unwrap(),
        b"half\n",
        "nothing lost from the old folder ({detail})"
    );
}

/// ONE hand-over of a task at a time. With work +
/// with work to two seats, 20 times: exactly one goes through, the
/// other prints the one sentence, record and branch agree, no file of
/// the person lost.
#[test]
fn real_iso_handwork_one_lock_with_with_twenty_times() {
    let rig = Rig::new("one-lock-ww");
    for round in 0..20 {
        let old = rig.spawn_seat(&format!("old{round}"), &rig.runtime_fail);
        let from = rig.seat_worktree(&old);
        let task = rig.create_task(&format!("one-lock with+with round {round}"));
        rig.ask(&old, &task);
        std::fs::write(from.join("half.txt"), b"half\n").unwrap();
        let seat_x = rig.spawn_seat(&format!("ww{round}x"), &rig.runtime_echo);
        let seat_y = rig.spawn_seat(&format!("ww{round}y"), &rig.runtime_echo);
        let tree_x = rig.seat_worktree(&seat_x);
        let tree_y = rig.seat_worktree(&seat_y);
        let head_x = git(&tree_x, &["rev-parse", "HEAD"]);
        let head_y = git(&tree_y, &["rev-parse", "HEAD"]);
        race_once(
            &rig,
            &task,
            &from,
            &seat_x,
            &tree_x,
            &head_x,
            false,
            &seat_y,
            &tree_y,
            &head_y,
            false,
            &format!("with+with round {round}"),
        );
    }
}

/// With work + without work to two seats, 20
/// times: exactly one goes through, the other prints the one
/// sentence, record and branch agree, no file of the person lost.
#[test]
fn real_iso_handwork_one_lock_with_without_twenty_times() {
    let rig = Rig::new("one-lock-wu");
    for round in 0..20 {
        let old = rig.spawn_seat(&format!("old{round}"), &rig.runtime_fail);
        let from = rig.seat_worktree(&old);
        let task = rig.create_task(&format!("one-lock with+without round {round}"));
        rig.ask(&old, &task);
        std::fs::write(from.join("half.txt"), b"half\n").unwrap();
        let seat_x = rig.spawn_seat(&format!("wu{round}x"), &rig.runtime_echo);
        let seat_y = rig.spawn_seat(&format!("wu{round}y"), &rig.runtime_echo);
        let tree_x = rig.seat_worktree(&seat_x);
        let tree_y = rig.seat_worktree(&seat_y);
        let head_x = git(&tree_x, &["rev-parse", "HEAD"]);
        let head_y = git(&tree_y, &["rev-parse", "HEAD"]);
        race_once(
            &rig,
            &task,
            &from,
            &seat_x,
            &tree_x,
            &head_x,
            false,
            &seat_y,
            &tree_y,
            &head_y,
            true,
            &format!("with+without round {round}"),
        );
    }
}

/// One stopped race: the holder starts, pauses after the record
/// with the task's lock held, and the rival starts while it stands:
/// the rival prints the one sentence and changes nothing, the
/// released holder finishes whole. A barrier cannot overlap two
/// record-only resumes reliably; the stop overlaps them every time.
#[allow(clippy::too_many_arguments)]
fn stopped_race(
    rig: &Rig,
    round: u32,
    task: &str,
    from: &Path,
    holder: &[String],
    rival: &[String],
    holder_seat: &str,
    holder_tree: &Path,
    holder_without: bool,
    detail: &str,
) {
    let holder_args: Vec<&str> = holder.iter().map(String::as_str).collect();
    let rival_args: Vec<&str> = rival.iter().map(String::as_str).collect();
    let stop_dir = rig.dir.join(format!("stop-ru-{round}"));
    std::fs::create_dir(&stop_dir).unwrap();
    let stop_str = stop_dir.to_str().unwrap().to_string();
    let mut child = rig
        .command_with_env(
            &holder_args,
            &[
                ("WEFTON_HANDOVER_STOP_AFTER", "record"),
                ("WEFTON_HANDOVER_STOP_DIR", stop_str.as_str()),
            ],
        )
        .spawn()
        .expect("holder starts");
    let waiting = stop_dir.join("record.waiting");
    let start = std::time::Instant::now();
    while !waiting.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "holder reaches its stop ({detail})"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "holder pauses, it does not exit ({detail})"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let before = (
        task_field(&rig.data, task, "assignee"),
        format!("{:?}", rig.carried_work(task)),
    );
    let refused = rig.call(&rival_args, Duration::from_secs(90));
    assert!(
        !refused.status.success(),
        "the rival loses while the holder stands ({detail}): {refused:?}"
    );
    assert_busy_sentence(&refused, detail);
    assert_eq!(
        (
            task_field(&rig.data, task, "assignee"),
            format!("{:?}", rig.carried_work(task))
        ),
        before,
        "the rival changed nothing ({detail})"
    );
    std::fs::write(stop_dir.join("record.go"), "go\n").unwrap();
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "holder finishes ({detail})"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "holder wins ({detail}): {status:?}");
    assert!(
        rig.data
            .join("projects")
            .join(PROJECT)
            .join("locks")
            .join(format!("handover-{task}.lock"))
            .is_file(),
        "the task's lock file stands ({detail})"
    );
    assert_eq!(
        task_field(&rig.data, task, "assignee"),
        holder_seat,
        "assignee ({detail})"
    );
    let JsonValue::Object(record) = rig.carried_work(task) else {
        panic!("the final record stands ({detail})");
    };
    let want = if holder_without { "skipped" } else { "carried" };
    assert_eq!(
        record.get("state"),
        Some(&text(want)),
        "{record:?} ({detail})"
    );
    assert_eq!(
        record.get("to"),
        Some(&text(holder_seat)),
        "{record:?} ({detail})"
    );
    if holder_without {
        assert!(
            !holder_tree.join("half.txt").exists(),
            "a skip carries no files ({detail})"
        );
    } else {
        assert_eq!(
            std::fs::read(holder_tree.join("half.txt")).unwrap(),
            b"half\n",
            "the winner holds all work ({detail})"
        );
    }
    assert_eq!(
        std::fs::read(from.join("half.txt")).unwrap(),
        b"half\n",
        "nothing lost from the old folder ({detail})"
    );
}

/// Resume + without work to one seat after a kill
/// at base (the move landed, the record is pending: the reviewer's
/// P1 ordering), 20 times with alternating holders: exactly one goes
/// through, the other prints the one sentence, record and branch
/// agree, no file of the person lost.
#[test]
fn real_iso_handwork_one_lock_resume_without_twenty_times() {
    let rig = Rig::new("one-lock-ru");
    for round in 0..20 {
        let old = rig.spawn_seat(&format!("old{round}"), &rig.runtime_fail);
        let from = rig.seat_worktree(&old);
        let task = rig.create_task(&format!("one-lock resume+without round {round}"));
        rig.ask(&old, &task);
        std::fs::write(from.join("half.txt"), b"half\n").unwrap();
        let seat_b = rig.spawn_seat(&format!("ru{round}b"), &rig.runtime_echo);
        let tree_b = rig.seat_worktree(&seat_b);
        let killed = rig.call_with_env(
            &[
                "task",
                "hand-over",
                &task,
                "--project",
                PROJECT,
                "--agent",
                &seat_b,
            ],
            &[("WEFTON_HANDOVER_DIE_AFTER", "base")],
            Duration::from_secs(90),
        );
        assert_eq!(
            killed.status.code(),
            Some(97),
            "killed at base (resume+without round {round}): {killed:?}"
        );
        let resume = vec![
            "task".to_string(),
            "hand-over".to_string(),
            task.clone(),
            "--project".to_string(),
            PROJECT.to_string(),
            "--agent".to_string(),
            seat_b.clone(),
        ];
        let mut without = resume.clone();
        without.push("--without-work".to_string());
        // Alternate who holds the lock, so both orders run.
        let (holder, rival, holder_without) = if round % 2 == 0 {
            (&resume, &without, false)
        } else {
            (&without, &resume, true)
        };
        stopped_race(
            &rig,
            round,
            &task,
            &from,
            holder,
            rival,
            &seat_b,
            &tree_b,
            holder_without,
            &format!("resume+without round {round}"),
        );
    }
}

/// Kill -9 of a hand-over in the middle releases
/// the lock (the kernel drops it); the next run gets the lock and
/// finishes, the winner whole.
#[test]
fn real_iso_handwork_lock_kill9_rerun_finishes() {
    let rig = Rig::new("lock-kill9");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("");
    rig.ask(&old, &task);
    let base_before = task_field(&rig.data, &task, "assignedBase");
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    let seat_a = rig.spawn_seat("seat-a", &rig.runtime_echo);
    let folder_a = rig.seat_worktree(&seat_a);
    // A starts and pauses after build, holding the task's lock.
    let stop_dir = rig.dir.join("stop-build");
    std::fs::create_dir(&stop_dir).unwrap();
    let stop_str = stop_dir.to_str().unwrap().to_string();
    let mut child = rig
        .command_with_env(
            &[
                "task",
                "hand-over",
                task.as_str(),
                "--project",
                PROJECT,
                "--agent",
                seat_a.as_str(),
            ],
            &[
                ("WEFTON_HANDOVER_STOP_AFTER", "build"),
                ("WEFTON_HANDOVER_STOP_DIR", stop_str.as_str()),
            ],
        )
        .spawn()
        .expect("A starts");
    let waiting = stop_dir.join("build.waiting");
    let start = std::time::Instant::now();
    while !waiting.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "A reaches its stop"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "A pauses, it does not exit"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        rig.data
            .join("projects")
            .join(PROJECT)
            .join("locks")
            .join(format!("handover-{task}.lock"))
            .is_file(),
        "A holds the task's lock file"
    );
    // A rival now prints the one sentence.
    let refused = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &seat_a,
        ],
        Duration::from_secs(90),
    );
    assert!(
        !refused.status.success(),
        "a rival loses while A stands: {refused:?}"
    );
    assert_busy_sentence(&refused, "kill9");
    // Kill -9 A in the middle: only this child we started ourselves.
    assert!(child.id() > 1, "a real child pid");
    child.kill().expect("kill -9 A");
    let status = child.wait().expect("A reaped");
    assert!(!status.success(), "A died by signal: {status:?}");
    // The next run gets the lock and finishes.
    let handed = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &seat_a,
        ],
        Duration::from_secs(90),
    );
    assert!(
        handed.status.success(),
        "the next run finishes after kill -9: {handed:?}"
    );
    assert_winner_whole(
        &rig,
        &task,
        &old,
        &seat_a,
        &folder_a,
        &from,
        &base_before,
        "build",
        "kill9",
    );
}

#[test]
fn real_iso_review_r8_ignored_destination_is_not_overwritten() {
    let rig = Rig::new("review-ignored");
    std::fs::write(rig.repo.join(".gitignore"), "collision.local\n").unwrap();
    git(&rig.repo, &["add", ".gitignore"]);
    git(&rig.repo, &["commit", "-qm", "ignore local"]);
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("review ignored");
    rig.ask(&old, &task);
    std::fs::write(from.join("collision.local"), b"old carried\n").unwrap();
    git(&from, &["add", "-f", "collision.local"]);
    git(&from, &["commit", "-qm", "carry collision"]);
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let dest = rig.seat_worktree(&new);
    std::fs::write(dest.join("collision.local"), b"unsaved destination\n").unwrap();
    let result = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &new,
        ],
        Duration::from_secs(90),
    );
    assert_eq!(
        std::fs::read(dest.join("collision.local")).unwrap(),
        b"unsaved destination\n",
        "ignored file must survive: {result:?}"
    );
    assert!(
        !result.status.success(),
        "collision must refuse: {result:?}"
    );
}

#[test]
fn real_iso_review_r8_refusal_must_not_suggest_destructive_reset() {
    let rig = Rig::new("review-advice");
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task("review advice");
    rig.ask(&old, &task);
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let dest = rig.seat_worktree(&new);
    git(&dest, &["rm", "-q", "README.md"]);
    git(&dest, &["commit", "-qm", "my own deletion"]);
    std::fs::write(dest.join("README.md"), b"unsaved destination\n").unwrap();
    let result = rig.call(
        &[
            "task",
            "hand-over",
            &task,
            "--project",
            PROJECT,
            "--agent",
            &new,
        ],
        Duration::from_secs(90),
    );
    let said = format!(
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!result.status.success());
    assert!(said.contains("my own deletion"), "{said}");
    assert!(
        !said.contains("reset --hard"),
        "advice would destroy an untracked file: {said}"
    );
    assert_eq!(
        std::fs::read(dest.join("README.md")).unwrap(),
        b"unsaved destination\n"
    );
}

fn review_r8_interrupted_with_new_commit(step: &str) {
    let rig = Rig::new(&format!("review-commit-{step}"));
    let old = rig.spawn_seat("old", &rig.runtime_fail);
    let from = rig.seat_worktree(&old);
    let task = rig.create_task(&format!("review commit {step}"));
    rig.ask(&old, &task);
    std::fs::write(from.join("half.txt"), b"half\n").unwrap();
    let new = rig.spawn_seat("new", &rig.runtime_echo);
    let dest = rig.seat_worktree(&new);
    let args = [
        "task",
        "hand-over",
        task.as_str(),
        "--project",
        PROJECT,
        "--agent",
        new.as_str(),
    ];
    let interrupted = rig.call_with_env(
        &args,
        &[("WEFTON_HANDOVER_DIE_AFTER", step)],
        Duration::from_secs(90),
    );
    assert_eq!(interrupted.status.code(), Some(97));
    std::fs::write(dest.join("my-new-work.txt"), b"new work\n").unwrap();
    git(&dest, &["add", "my-new-work.txt"]);
    git(&dest, &["commit", "-qm", "work after interruption"]);
    let own = git(&dest, &["rev-parse", "HEAD"]);
    let result = if step == "branch" {
        rig.call(
            &[
                "task",
                "hand-over",
                &task,
                "--project",
                PROJECT,
                "--agent",
                &new,
                "--without-work",
            ],
            Duration::from_secs(90),
        )
    } else {
        rig.call(
            &[
                "agent",
                "ask",
                "--project",
                PROJECT,
                "--agent",
                &new,
                "--task",
                &task,
                "--from",
                &rig.leader,
            ],
            Duration::from_secs(90),
        )
    };
    assert_eq!(
        git(&dest, &["rev-parse", "HEAD"]),
        own,
        "new commit must stay at the branch: {result:?}"
    );
    assert_eq!(
        std::fs::read(dest.join("my-new-work.txt")).unwrap(),
        b"new work\n"
    );
}

#[test]
fn real_iso_review_r8_skip_preserves_commits_after_interruption() {
    review_r8_interrupted_with_new_commit("branch");
}
#[test]
fn real_iso_review_r8_ask_preserves_commits_after_interruption() {
    review_r8_interrupted_with_new_commit("move");
}

/// A real SIGKILL at every hand-over stop releases the lock; the
/// next command completes the same transfer without losing work.
#[test]
fn real_iso_review_r8_kill9_at_every_step() {
    for step in [
        "mark", "build", "checkout", "branch", "move", "base", "record",
    ] {
        let rig = Rig::new(&format!("review-kill-{step}"));
        let old = rig.spawn_seat("old", &rig.runtime_fail);
        let from = rig.seat_worktree(&old);
        let task = rig.create_task(&format!("review kill {step}"));
        rig.ask(&old, &task);
        let base = task_field(&rig.data, &task, "assignedBase");
        std::fs::write(from.join("half.txt"), b"half\n").unwrap();
        let seat = rig.spawn_seat("next", &rig.runtime_echo);
        let dest = rig.seat_worktree(&seat);
        let stop = rig.dir.join("stop");
        std::fs::create_dir(&stop).unwrap();
        let args = [
            "task",
            "hand-over",
            task.as_str(),
            "--project",
            PROJECT,
            "--agent",
            seat.as_str(),
        ];
        let mut child = rig
            .command_with_env(
                &args,
                &[
                    ("WEFTON_HANDOVER_STOP_AFTER", step),
                    ("WEFTON_HANDOVER_STOP_DIR", stop.to_str().unwrap()),
                ],
            )
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        while !stop.join(format!("{step}.waiting")).exists() {
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "stop after {step}"
            );
            assert!(
                child.try_wait().unwrap().is_none(),
                "child alive after {step}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let rival = rig.call(&args, Duration::from_secs(90));
        assert!(!rival.status.success(), "rival after {step}: {rival:?}");
        assert_busy_sentence(&rival, step);
        assert!(
            child.id() > 1,
            "only the child started by this test is killed"
        );
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        let retried = rig.call(&args, Duration::from_secs(90));
        assert!(retried.status.success(), "retry after {step}: {retried:?}");
        assert_winner_whole(
            &rig,
            &task,
            &old,
            &seat,
            &dest,
            &from,
            &base,
            step,
            "real kill9",
        );
    }
}

// Seating's finish must not undo a skip. Interrupt a carry after `move`
// (assignee already B, marker pending carry), then race a `--without-work`
// resume (skip) against an `agent ask` for B (which runs finish_moved).
// Exactly one final record wins, and record and branch always agree:
// skipped => no half.txt in B, carried => half.txt in B. On r8 (finish
// without the lock) the skip wins the record while the seating wins the
// branch, so half.txt reappears after a skip.
#[test]
fn real_iso_handwork_r9_runner_must_not_undo_skip_twenty_times() {
    let rig = Rig::new("r9-runner-skip");
    for round in 0..20 {
        let old = rig.spawn_seat(&format!("old{round}"), &rig.runtime_fail);
        let from = rig.seat_worktree(&old);
        let task = rig.create_task(&format!("r9 runner must not undo skip round {round}"));
        rig.ask(&old, &task);
        std::fs::write(from.join("half.txt"), b"half\n").unwrap();
        let seat_b = rig.spawn_seat(&format!("r9b{round}"), &rig.runtime_echo);
        let tree_b = rig.seat_worktree(&seat_b);
        let killed = rig.call_with_env(
            &[
                "task",
                "hand-over",
                &task,
                "--project",
                PROJECT,
                "--agent",
                &seat_b,
            ],
            &[("WEFTON_HANDOVER_DIE_AFTER", "move")],
            Duration::from_secs(90),
        );
        assert_eq!(
            killed.status.code(),
            Some(97),
            "killed after move (round {round}): {killed:?}"
        );
        assert_eq!(
            task_field(&rig.data, &task, "assignee"),
            seat_b,
            "move landed (round {round})"
        );
        let skip_words = [
            "task".to_string(),
            "hand-over".to_string(),
            task.clone(),
            "--project".to_string(),
            PROJECT.to_string(),
            "--agent".to_string(),
            seat_b.clone(),
            "--without-work".to_string(),
        ];
        let ask_words = vec![
            "agent".to_string(),
            "ask".to_string(),
            "--project".to_string(),
            PROJECT.to_string(),
            "--agent".to_string(),
            seat_b.clone(),
            "--task".to_string(),
            task.clone(),
            "--from".to_string(),
            rig.leader.clone(),
        ];
        let barrier = std::sync::Barrier::new(2);
        let (skip_out, ask_out) = std::thread::scope(|scope| {
            let skip_done = scope.spawn(|| {
                barrier.wait();
                rig.call(
                    &skip_words.iter().map(String::as_str).collect::<Vec<_>>(),
                    Duration::from_secs(120),
                )
            });
            let ask_done = scope.spawn(|| {
                barrier.wait();
                rig.call(
                    &ask_words.iter().map(String::as_str).collect::<Vec<_>>(),
                    Duration::from_secs(120),
                )
            });
            (skip_done.join().unwrap(), ask_done.join().unwrap())
        });
        // At least the lock holder finishes; the loser is refused or
        // queued behind it. What matters is record and branch agree.
        assert!(
            skip_out.status.success() || ask_out.status.success(),
            "one finishes (round {round}): skip={skip_out:?} ask={ask_out:?}"
        );
        let JsonValue::Object(record) = rig.carried_work(&task) else {
            panic!("final record stands (round {round})");
        };
        let state = match record.get("state") {
            Some(JsonValue::String(state)) => state.clone(),
            other => panic!("record has a state (round {round}): {record:?} {other:?}"),
        };
        assert!(
            state == "skipped" || state == "carried",
            "one winner (round {round}): {record:?}"
        );
        assert_eq!(
            record.get("to"),
            Some(&text(&seat_b)),
            "{record:?} (round {round})"
        );
        if state == "skipped" {
            assert!(
                !tree_b.join("half.txt").exists(),
                "runner restored work after skip (round {round}): skip={skip_out:?} ask={ask_out:?}"
            );
        } else {
            assert_eq!(
                std::fs::read(tree_b.join("half.txt")).unwrap(),
                b"half\n",
                "carry winner holds all work (round {round})"
            );
        }
        assert_eq!(
            std::fs::read(from.join("half.txt")).unwrap(),
            b"half\n",
            "nothing lost from the old folder (round {round})"
        );
    }
}

// The task lock covers the report. First hand-over to A pauses
// during its report (row written, lock held); a second hand-over of
// the same task to B must be refused busy and change nothing; the
// released first prints what IT did (assignee A in JSON and message).
// On r8 (lock released before the report) the second succeeds while
// the first reports, and the first JSON names B while its message
// names A.
#[test]
fn real_iso_handwork_r9_lock_covers_report_twenty_times() {
    let rig = Rig::new("r9-report");
    for round in 0..20u32 {
        let old = rig.spawn_seat(&format!("old{round}"), &rig.runtime_fail);
        let from = rig.seat_worktree(&old);
        let task = rig.create_task(&format!("r9 lock covers report round {round}"));
        rig.ask(&old, &task);
        std::fs::write(from.join("half.txt"), b"half\n").unwrap();
        let seat_a = rig.spawn_seat(&format!("r9a{round}"), &rig.runtime_echo);
        let seat_b = rig.spawn_seat(&format!("r9c{round}"), &rig.runtime_echo);
        let tree_a = rig.seat_worktree(&seat_a);
        let tree_b = rig.seat_worktree(&seat_b);
        let head_b = git(&tree_b, &["rev-parse", "HEAD"]);
        let stop_dir = rig.dir.join(format!("stop-report-{round}"));
        std::fs::create_dir(&stop_dir).unwrap();
        let stop_str = stop_dir.to_str().unwrap().to_string();
        let first_args = [
            "task",
            "hand-over",
            task.as_str(),
            "--project",
            PROJECT,
            "--agent",
            seat_a.as_str(),
        ];
        let mut child = rig
            .command_with_env(
                &first_args,
                &[
                    ("WEFTON_HANDOVER_STOP_AFTER", "report"),
                    ("WEFTON_HANDOVER_STOP_DIR", stop_str.as_str()),
                ],
            )
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("first starts");
        let waiting = stop_dir.join("report.waiting");
        let start = std::time::Instant::now();
        while !waiting.exists() {
            assert!(
                start.elapsed() < Duration::from_secs(120),
                "first reaches its report stop (round {round})"
            );
            assert!(
                child.try_wait().unwrap().is_none(),
                "first pauses, it does not exit (round {round})"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        // The row is written (assignee A) while the first still reports.
        assert_eq!(
            task_field(&rig.data, &task, "assignee"),
            seat_a,
            "first wrote its row before its report (round {round})"
        );
        let before = format!("{:?}", rig.carried_work(&task));
        let second = rig.call(
            &[
                "task",
                "hand-over",
                &task,
                "--project",
                PROJECT,
                "--agent",
                &seat_b,
            ],
            Duration::from_secs(90),
        );
        assert!(
            !second.status.success(),
            "second loses while first reports (round {round}): {second:?}"
        );
        assert_busy_sentence(&second, &format!("report round {round}"));
        assert_eq!(
            format!("{:?}", rig.carried_work(&task)),
            before,
            "second changed nothing (round {round})"
        );
        std::fs::write(stop_dir.join("report.go"), "go\n").unwrap();
        let output = {
            let start = std::time::Instant::now();
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success(), "first wins (round {round}): {status:?}");
                    break child.wait_with_output().unwrap();
                }
                assert!(
                    start.elapsed() < Duration::from_secs(120),
                    "first finishes (round {round})"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        // What it prints is what IT did: JSON and message name A.
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let said = format!("{stdout}\n{stderr}");
        let json: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            serde_json::from_slice::<Value>(
                output
                    .stdout
                    .trim_ascii_end()
                    .rsplit(|byte| *byte == b'\n')
                    .next()
                    .unwrap(),
            )
            .unwrap()
        });
        assert_eq!(
            json["assignee"].as_str(),
            Some(seat_a.as_str()),
            "first JSON names its own seat (round {round}): {said}"
        );
        assert!(
            said.contains(&format!("handed over to {seat_a}")),
            "first message names its own seat (round {round}): {said}"
        );
        assert!(
            !said.contains(&seat_b),
            "first names no other seat (round {round}): {said}"
        );
        assert_eq!(
            task_field(&rig.data, &task, "assignee"),
            seat_a,
            "assignee (round {round})"
        );
        assert_eq!(
            std::fs::read(tree_a.join("half.txt")).unwrap(),
            b"half\n",
            "winner holds all work (round {round})"
        );
        assert_eq!(
            git(&tree_b, &["rev-parse", "HEAD"]),
            head_b,
            "loser branch untouched (round {round})"
        );
        assert!(
            !tree_b.join("half.txt").exists(),
            "loser folder untouched (round {round})"
        );
        assert_eq!(
            std::fs::read(from.join("half.txt")).unwrap(),
            b"half\n",
            "nothing lost from the old folder (round {round})"
        );
    }
}
