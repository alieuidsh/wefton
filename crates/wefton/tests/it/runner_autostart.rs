//! ACCEPTANCE: every command that queues runner-served work restarts an
//! idle-exited runner through the store commit wake note.
#![cfg(target_os = "linux")]

use crate::harness::review_loop::{bind, number, put, text};

/// This suite tests auto-start itself, so it builds its commands by hand
/// instead of using the shared harness helper (which forces auto-start
/// off): the override stays `1` here to opt back in explicitly.
fn run(root: &Path, args: &[&str]) -> std::process::Output {
    wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(args)
        .arg("--data-dir")
        .arg(root)
        .env("WEFTON_RUNNER_AUTO_START", "1")
        .output()
        .unwrap()
}

/// The same production path with the override REMOVED: covers the default
/// (no override, auto-start enabled) on a temp-dir data dir.
fn run_default(root: &Path, args: &[&str]) -> std::process::Output {
    wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(args)
        .arg("--data-dir")
        .arg(root)
        .env_remove("WEFTON_RUNNER_AUTO_START")
        .output()
        .unwrap()
}
use std::path::Path;
use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::StorePort;

pub(crate) const PROJECT: &str = "project_000000000000000000000000000000a1";
const REVIEWER: &str = "agent_000000000000000000000000000000c3";
const TASK: &str = "task_000000000000000000000000000000d4";
const ACTOR: &str = "human:operator";

/// Opens the project store for the stop guard. This suite owns the
/// concrete store so the shared guard stays behind the port trait.
fn open_project_store(dir: std::path::PathBuf) -> Box<dyn StorePort> {
    Box::new(wefton_storage::st_store::open_file_store(
        wefton_storage::st_store::FileStoreOptions {
            dir,
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        },
    ))
}

pub(crate) struct Root {
    // Declared first so it drops first: the guard stops and reaps the
    // daemon through `runner stop` BEFORE the temp dir is removed, even
    // when an assertion fails mid-test.
    _guard: wefton_testkit::RunnerStopGuard,
    _temp: wefton_testkit::ForceTempDir,
}

impl Root {
    pub(crate) fn path(&self) -> &Path {
        self._temp.path()
    }
}

pub(crate) fn temp_root() -> Root {
    let temp = wefton_testkit::ForceTempDir::named("autostart").unwrap();
    let guard = wefton_testkit::RunnerStopGuard::new(
        env!("CARGO_BIN_EXE_wefton"),
        temp.path().to_path_buf(),
        PROJECT,
        ACTOR,
        open_project_store,
    );
    Root {
        _guard: guard,
        _temp: temp,
    }
}

pub(crate) fn seed_project(dir: &Path) {
    let repo = dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(repo.join("work.txt"), "initial").unwrap();
    for step in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.email", "fixture@example.com"],
        vec!["config", "user.name", "fixture"],
        vec!["add", "."],
        vec!["commit", "-qm", "initial"],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(&step)
                .current_dir(&repo)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let engine = dir.join("engine");
    std::fs::write(&engine, b"").unwrap();
    let sandbox = JsonValue::Object(
        [
            ("runtime".into(), text("bubblewrap")),
            ("executable".into(), text(engine.to_str().unwrap())),
            ("image".into(), text("name:tag")),
            ("network".into(), text("none")),
        ]
        .into(),
    );
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [
            ("name", text("fixture")),
            ("repo", text(repo.to_str().unwrap())),
            (
                "policy",
                JsonValue::Object(
                    [
                        ("sandbox".into(), sandbox),
                        // The launch plan's reviewer is of the author's vendor.
                        (
                            "review".into(),
                            JsonValue::Object([("diversity".into(), text("off"))].into()),
                        ),
                        ("limits".into(), JsonValue::Object(Default::default())),
                    ]
                    .into(),
                ),
            ),
            ("policyRevision", number(1)),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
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
        &bind(dir),
        "model-policy",
        "policy",
        [("catalog", JsonValue::Array(catalog.into()))],
    );
    let registry = dir.join("runtimes");
    std::fs::create_dir_all(&registry).unwrap();
    std::fs::write(
        registry.join("registry.json"),
        r#"{"version":1,"runtimes":[{"id":"openai.codex","state":"READY"}]}"#,
    )
    .unwrap();
    put(
        &bind(&dir.join("projects").join(PROJECT)),
        "agents",
        REVIEWER,
        [
            ("projectId", text(PROJECT)),
            ("role", text("reviewer")),
            ("name", text("reviewer")),
            ("status", text("IDLE")),
            ("runtimePluginId", text("openai.codex")),
            ("vendor", text("another")),
            ("modelId", text("gpt-5.6-sol")),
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
            ("effort", text("high")),
            ("createdAt", text("2025-01-01T00:00:00.000Z")),
        ],
    );
}

fn seed_idle_exited(dir: &Path) {
    let store = bind(&dir.join("projects").join(PROJECT));
    // The epoch only grows, as in the product: a child that an earlier leg
    // spawned and that starts late must not take over in the next one.
    let epoch = match store.get("runner-control", PROJECT).unwrap() {
        Some(row) => match row.fields.get("epoch") {
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
                u64::try_from(*n).unwrap_or(0)
            }
            _ => 0,
        },
        None => 0,
    };
    let _ = store.delete("runner-control", PROJECT, None);
    put(
        &store,
        "runner-control",
        PROJECT,
        [
            ("wanted", text("run")),
            ("epoch", number(epoch + 1)),
            ("holder_pid", JsonValue::Null),
            ("holder_started_ms", JsonValue::Null),
        ],
    );
}

pub(crate) fn runner_running(dir: &Path) -> bool {
    let store = bind(&dir.join("projects").join(PROJECT));
    store
        .get("runner-control", PROJECT)
        .unwrap()
        .is_some_and(|row| {
            row.fields
                .get("holder_pid")
                .is_some_and(|pid| !matches!(pid, JsonValue::Null))
                && row.fields.get("wanted") != Some(&text("stopped"))
        })
}

/// Stops the daemon to tidy up: the tests that follow mean an idle exit.
fn stop_and_wait(dir: &Path) {
    stop_by_decision(dir);
    seed_idle_exited(dir);
}

pub(crate) fn stop_by_decision(dir: &Path) {
    let stop = run(
        dir,
        &["runner", "stop", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(
        stop.status.success(),
        "runner stop: {}",
        String::from_utf8_lossy(&stop.stderr)
    );
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(90) {
        let store = bind(&dir.join("projects").join(PROJECT));
        let stopped = store
            .get("runner-control", PROJECT)
            .unwrap()
            .is_some_and(|row| {
                matches!(row.fields.get("holder_pid"), Some(JsonValue::Null) | None)
            });
        if stopped {
            // The legs that follow treat the stopped daemon as an
            // idle-exited one: re-arm the wish (run, no holder) so the
            // next queued command may start it again. A person's stop
            // is asserted separately and keeps the stopped wish.
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    panic!("daemon did not stop within 90s");
}

fn assert_restarted(dir: &Path, output: &std::process::Output, command: &str) {
    assert!(
        output.status.success(),
        "{command}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The detached child claims the record after the queueing command exits.
    let start = std::time::Instant::now();
    while !runner_running(dir) && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(100));
    }
    if !runner_running(dir) {
        let store = bind(&dir.join("projects").join(PROJECT));
        let control = store.get("runner-control", PROJECT).unwrap();
        panic!(
            "{command} queued work but the runner did not restart; stderr: {}; control={:?}",
            String::from_utf8_lossy(&output.stderr),
            control.map(|row| row.fields)
        );
    }
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("started the runner"),
        "{command} must print the plain auto-start line to stderr"
    );
}

fn seed_failed_message(dir: &Path, id: &str, to: &str) {
    seed_message_state(dir, id, to, "FAILED", Some("failed"));
}

fn seed_message_state(dir: &Path, id: &str, to: &str, delivery_state: &str, outcome: Option<&str>) {
    let body = JsonValue::Object([("text".to_string(), text("do the thing"))].into());
    put(
        &bind(&dir.join("projects").join(PROJECT)),
        "messages",
        id,
        [
            ("schema_version", text("1")),
            ("message_id", text(id)),
            ("project_id", text(PROJECT)),
            ("from", text(ACTOR)),
            ("to", text(to)),
            ("type", text("TASK_ASSIGN")),
            ("body", body),
            ("idempotency_key", text("retry-probe-key")),
            ("priority", text("normal")),
            ("delivery_state", text(delivery_state)),
            ("seq", number(7)),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", outcome.map(text).unwrap_or(JsonValue::Null)),
            ("response_required", JsonValue::Bool(true)),
        ],
    );
}

#[test]
fn real_iso_queuing_commands_restart_an_idle_exited_runner() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);

    // `agent spawn` writes its first turn message through the send path.
    seed_idle_exited(dir);
    let leader = run(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "leader",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "lead",
            "--task-title",
            "lead",
            "--task-text",
            "lead",
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &leader, "agent spawn (leader)");
    stop_and_wait(dir);

    // A worker spawn on the idle-exited runner restarts it as well.
    seed_idle_exited(dir);
    let worker = run(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "worker",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "w1",
            "--task-title",
            "work",
            "--task-text",
            "do the thing",
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &worker, "agent spawn (worker)");
    let spawned: serde_json::Value = serde_json::from_slice(&worker.stdout).unwrap();
    let worker_id = spawned["agentId"].as_str().unwrap().to_string();
    stop_and_wait(dir);

    let store = bind(&dir.join("projects").join(PROJECT));
    store
        .update("agents", &worker_id, None, &mut |row| {
            row.fields.insert("paused".into(), JsonValue::Bool(true));
            Ok(None)
        })
        .unwrap();
    let resumed = run(
        dir,
        &[
            "agent",
            "resume",
            &worker_id,
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &resumed, "agent resume");
    stop_and_wait(dir);

    // `message retry` re-queues through the retry path.
    seed_failed_message(dir, "msg_failed_retry_probe", &worker_id);
    seed_idle_exited(dir);
    let retried = run(
        dir,
        &[
            "message",
            "retry",
            "msg_failed_retry_probe",
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &retried, "message retry");
    stop_and_wait(dir);

    seed_review_worktree(dir, &worker_id);
    // A rework verdict through `review record` sends a rework request.
    let base = bind(&dir.join("projects").join(PROJECT))
        .get("agents", &worker_id)
        .unwrap()
        .unwrap()
        .fields["base"]
        .clone();
    put(
        &bind(&dir.join("projects").join(PROJECT)),
        "tasks",
        TASK,
        [
            ("projectId", text(PROJECT)),
            ("assignedBase", base),
            ("assignee", text(&worker_id)),
            ("state", text("REPORTED")),
            ("description", text("repair the file")),
            ("summary", text("original report")),
            ("reportRevision", number(1)),
            ("mod", wefton_mods::core::builtin_selection().to_json()),
        ],
    );
    let assign_out = run(
        dir,
        &[
            "review",
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--reviewer",
            REVIEWER,
            "--json",
        ],
    );
    assert!(
        assign_out.status.success(),
        "review assign: {}",
        String::from_utf8_lossy(&assign_out.stderr)
    );
    assert_restarted(dir, &assign_out, "review assign");
    let assigned: serde_json::Value = serde_json::from_slice(&assign_out.stdout).unwrap();
    let request = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    stop_and_wait(dir);
    seed_idle_exited(dir);
    let recorded = run(
        dir,
        &[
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
            "FAIL",
            "--request",
            &request,
        ],
    );
    assert_restarted(dir, &recorded, "review record (rework)");
    stop_and_wait(dir);

    // `runner.auto_start=false` opts out: the command still succeeds in
    // queuing and the runner stays stopped.
    let set = run(
        dir,
        &[
            "project",
            "limits",
            "set",
            "runner.auto_start=false",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
        ],
    );
    assert!(set.status.success());
    seed_failed_message(dir, "msg_failed_retry_probe_2", &worker_id);
    seed_idle_exited(dir);
    bind(&dir.join("projects").join(PROJECT))
        .delete("runner-control", PROJECT, None)
        .unwrap();
    let quiet = run(
        dir,
        &[
            "message",
            "retry",
            "msg_failed_retry_probe_2",
            "--actor",
            ACTOR,
        ],
    );
    assert!(
        !runner_running(dir),
        "auto_start=false must leave the idle-exited runner stopped"
    );
    assert!(
        !String::from_utf8_lossy(&quiet.stderr).contains("started the runner"),
        "auto_start=false must print no start line"
    );
}

/// The reviewer's case: a data dir under the OS temp dir, no override, and
/// auto-start enabled (the default) DOES start the runner through the
/// production path (queue a message, observe the runner start). Product
/// behaviour must not depend on where the data directory lives.
#[test]
fn temp_data_dir_without_override_starts_the_runner() {
    let root = temp_root();
    let dir = root.path();
    let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let data = std::fs::canonicalize(dir).unwrap();
    assert!(
        data.starts_with(&tmp),
        "precondition: the data dir {data:?} must be under the OS temp dir {tmp:?}"
    );
    seed_project(dir);
    seed_idle_exited(dir);
    // A leader spawn writes its first turn message through the send path;
    // a worker spawn would need `--from`, so the leader is the minimal
    // production path here.
    let leader = run_default(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "leader",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "lead",
            "--task-title",
            "lead",
            "--task-text",
            "lead",
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &leader, "agent spawn (leader, no override)");
    stop_and_wait(dir);
}

fn recorded_pid(dir: &Path) -> Option<u32> {
    let store = bind(&dir.join("projects").join(PROJECT));
    let row = store.get("runner-control", PROJECT).unwrap()?;
    match row.fields.get("holder_pid") {
        Some(JsonValue::Number(JsonNumber::Unsigned(pid))) => u32::try_from(*pid).ok(),
        _ => None,
    }
}

fn pid_is_alive(pid: u32) -> bool {
    // A zombie reads as gone: the test is the reaper of its orphans, so a
    // dead daemon stays a zombie child of the test (nobody steals its
    // `wait`), and it is dead all the same.
    wefton_testkit::testproc::is_live_pid(pid)
}

/// `runner stop` returns only when the last writer is gone: the moment
/// it reports success, no process but this test may still hold the data
/// folder (the daemon's end-of-life writes are done), so a person who
/// stops the runner and removes or copies the folder meets no writer.
#[test]
fn real_iso_stopped_runner_holds_no_file_when_stop_returns() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    let started = run(
        dir,
        &["runner", "start", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(
        started.status.success(),
        "runner start: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    let begin = std::time::Instant::now();
    while !runner_running(dir) && begin.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(runner_running(dir), "the daemon must own the holder record");
    // The transient unit can unload between the stop's query and its
    // signal under parallel load ("Unit ... not loaded", a known product
    // race owned elsewhere): that says nothing about this test's
    // contract, so the stop is retried boundedly; a retry converges
    // (dead daemon, live daemon with or without a unit, all end here).
    let mut stop = None;
    for _ in 0..3 {
        let out = run(
            dir,
            &["runner", "stop", "--project", PROJECT, "--actor", ACTOR],
        );
        if out.status.success() || !String::from_utf8_lossy(&out.stderr).contains("not loaded") {
            stop = Some(out);
            break;
        }
        stop = Some(out);
    }
    let stop = stop.unwrap();
    assert!(
        stop.status.success(),
        "runner stop: {}",
        String::from_utf8_lossy(&stop.stderr)
    );
    // Bounded, not instant: a turn child the stop just ended may need a
    // moment to release its last handle, but nothing may linger. Writers
    // are processes, not open files: a writer between two writes holds
    // nothing, so the test waits for the descendants themselves.
    let owned = wefton_testkit::testproc::wait_for_descendants_gone(
        dir,
        wefton_testkit::testproc::auto_scope(),
        Duration::from_secs(30),
    );
    assert!(
        owned.is_empty(),
        "runner stop returned while its processes still lived: {}",
        owned
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    );
    let left = wefton_testkit::wait_for_holders_gone(dir, Duration::from_secs(30));
    assert!(
        left.is_empty(),
        "runner stop returned while writers still held the folder: {}",
        left.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    );
}

/// The drop guard stops a running daemon through the product's own stop
/// path and waits until its pid is gone and its lock is released.
#[test]
fn stop_guard_reaps_a_running_daemon() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    let started = run(
        dir,
        &["runner", "start", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(
        started.status.success(),
        "runner start: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    let begin = std::time::Instant::now();
    while !runner_running(dir) && begin.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(runner_running(dir), "the daemon must own the holder record");
    let pid = recorded_pid(dir).expect("a running daemon records its pid");
    assert!(
        pid_is_alive(pid),
        "the daemon must be alive before the drop"
    );
    drop(wefton_testkit::RunnerStopGuard::new(
        env!("CARGO_BIN_EXE_wefton"),
        dir.to_path_buf(),
        PROJECT,
        ACTOR,
        open_project_store,
    ));
    assert!(
        !pid_is_alive(pid),
        "the daemon pid must be gone after the guard drop"
    );
    let store = bind(&dir.join("projects").join(PROJECT));
    let row = store
        .get("runner-control", PROJECT)
        .unwrap()
        .expect("the control record is kept");
    assert_eq!(
        row.fields.get("holder_pid"),
        Some(&JsonValue::Null),
        "the holder must be released after the guard drop"
    );
}

#[test]
fn refused_commands_leave_the_control_record_untouched() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    // A refused stop (unparseable actor) changes nothing: no control
    // record is created by the refusal.
    let refused_stop = run(
        dir,
        &["runner", "stop", "--project", PROJECT, "--actor", "bogus"],
    );
    assert!(
        !refused_stop.status.success(),
        "a refused stop fails: {}",
        String::from_utf8_lossy(&refused_stop.stderr)
    );
    let store = bind(&dir.join("projects").join(PROJECT));
    assert!(
        store.get("runner-control", PROJECT).unwrap().is_none(),
        "a refused stop creates no control record"
    );
    let refused_start = run(
        dir,
        &["runner", "start", "--project", PROJECT, "--actor", "bogus"],
    );
    assert!(
        !refused_start.status.success(),
        "a refused start fails: {}",
        String::from_utf8_lossy(&refused_start.stderr)
    );
    assert!(
        store.get("runner-control", PROJECT).unwrap().is_none(),
        "a refused start creates no control record"
    );
    // A valid stop with no runner alive records the stopped wish; a
    // later refused stop leaves that record byte-equal.
    let stop = run(
        dir,
        &["runner", "stop", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(stop.status.success());
    let before = store.get("runner-control", PROJECT).unwrap();
    assert!(before.is_some(), "the valid stop recorded the wish");
    let refused_again = run(
        dir,
        &["runner", "stop", "--project", PROJECT, "--actor", "bogus"],
    );
    assert!(!refused_again.status.success());
    assert_eq!(
        store.get("runner-control", PROJECT).unwrap(),
        before,
        "a refused stop leaves the record byte-equal"
    );
}

#[cfg(feature = "test-runtime")]
#[test]
fn two_compositions_in_one_process_start_only_their_own_runner() {
    use std::sync::{Arc, mpsc};
    const CHECKPOINT_TIMEOUT: Duration = Duration::from_secs(45);
    fn refusal(
        _: &[String],
        _: &wefton_feature_ports::commands::GlobalContext,
        _: &mut dyn std::io::Write,
    ) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        Ok(wefton_cli::cli_output::ExitCode::UsageError)
    }

    let roots = [temp_root(), temp_root()];
    let handlers = Arc::new(wefton::installed_command_handlers(refusal, refusal));
    let (reached, checkpoints) = mpsc::channel();
    let mut jobs = Vec::new();
    for (index, root) in roots.iter().enumerate() {
        let dir = root.path().to_path_buf();
        seed_project(&dir);
        seed_failed_message(&dir, "msg_probe", REVIEWER);
        let handlers = handlers.clone();
        let reached = reached.clone();
        let (resume, release) = mpsc::channel();
        let task = std::thread::spawn(move || {
            let mut context = wefton::context_defaults::global_context();
            context.data_dir = dir;
            context.project = Some(PROJECT.into());
            context.actor = Some(ACTOR.into());
            let argv = ["message", "retry", "msg_probe", "--actor", ACTOR].map(str::to_owned);
            wefton::runner_ensure::with_test_runner_launch(
                env!("CARGO_BIN_EXE_wefton").into(),
                move |started| {
                    if !started {
                        reached.send(index).unwrap();
                        release.recv_timeout(CHECKPOINT_TIMEOUT).unwrap();
                    }
                },
                || {
                    wefton_cli::compose::run_installed_command_with_handlers(
                        &argv,
                        context,
                        refusal,
                        &handlers,
                        &mut Vec::new(),
                        &mut Vec::new(),
                    )
                    .map_err(|failure| failure.cause)
                    .unwrap()
                },
            )
        });
        jobs.push((resume, task));
    }
    drop(reached);
    let first = checkpoints.recv_timeout(CHECKPOINT_TIMEOUT).unwrap();
    let second = checkpoints.recv_timeout(CHECKPOINT_TIMEOUT).unwrap();
    assert_ne!(first, second, "both compositions reached their own ensure");
    for (resume, _) in &jobs {
        resume.send(()).unwrap();
    }
    for (root, (_, task)) in roots.iter().zip(jobs) {
        assert_eq!(
            task.join().unwrap(),
            wefton_cli::cli_output::ExitCode::Success
        );
        assert!(wait_running(root.path()));
        let pid = recorded_pid(root.path()).unwrap();
        let own_dir = root.path().canonicalize().unwrap();
        assert!(daemon_cmdline(pid).contains(own_dir.to_str().unwrap()));
    }
}

#[test]
fn after_a_stop_queued_work_waits_and_the_leader_is_told_once() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    seed_idle_exited(dir);
    let spawn = |role: &str, name: &str| {
        run(
            dir,
            &[
                "agent",
                "spawn",
                "--project",
                PROJECT,
                "--role",
                role,
                "--runtime",
                "openai.codex",
                "--model",
                "gpt-5.6-terra",
                "--effort",
                "high",
                "--name",
                name,
                "--task-title",
                name,
                "--task-text",
                name,
                "--actor",
                ACTOR,
            ],
        )
    };
    assert_restarted(dir, &spawn("leader", "lead"), "agent spawn (leader)");
    stop_by_decision(dir);
    for name in ["w1", "w2"] {
        let out = spawn("worker", name);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::thread::sleep(Duration::from_secs(2));
        assert!(!runner_running(dir), "queued work started a stopped runner");
    }
    let store = bind(&dir.join("projects").join(PROJECT));
    let inbox = store.get("leader-inbox", PROJECT).unwrap().expect("notice");
    assert_eq!(
        format!("{:?}", inbox.fields)
            .matches("runner_stopped")
            .count(),
        1,
        "{:?}",
        inbox.fields
    );
}

#[cfg(feature = "test-runtime")]
fn run_with_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .args(args)
        .arg("--data-dir")
        .arg(dir)
        .env("WEFTON_RUNNER_AUTO_START", "1");
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn spawn_leader_id(dir: &Path) -> String {
    let spawned = spawn_leader(dir);
    assert!(
        spawned.status.success(),
        "spawn leader: {}",
        String::from_utf8_lossy(&spawned.stderr)
    );
    let scoped = bind(&dir.join("projects").join(PROJECT));
    scoped
        .list("agents", &|_| true)
        .unwrap()
        .into_iter()
        .find(|row| row.fields.get("role") == Some(&text("leader")))
        .expect("the spawn registered a leader")
        .id
}

fn elect_leader(dir: &Path, leader: &str) {
    let acquired = run(
        dir,
        &[
            "leader",
            "acquire",
            "--agent",
            leader,
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
        ],
    );
    assert!(
        acquired.status.success(),
        "leader acquire: {}",
        String::from_utf8_lossy(&acquired.stderr)
    );
}

fn plan_id(dir: &Path) -> String {
    let planned = run(
        dir,
        &[
            "dispatch",
            "plan",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--goal",
            "goal: do the thing\nacceptance: test; inspect\nconstraints: local\n",
            "--json",
        ],
    );
    assert!(
        planned.status.success(),
        "dispatch plan: {}",
        String::from_utf8_lossy(&planned.stderr)
    );
    serde_json::from_slice::<serde_json::Value>(&planned.stdout).unwrap()["plan_id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn seed_review_worktree(dir: &Path, worker: &str) {
    let store = bind(&dir.join("projects").join(PROJECT));
    let existing = store.get("agents", worker).unwrap().unwrap();
    let worktree = dir.join("review-source");
    let output = wefton_testkit::git::command()
        .args(["clone", "-q"])
        .arg(dir.join("repo"))
        .arg(&worktree)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    store
        .update("agents", worker, Some(existing.version), &mut |row| {
            row.fields
                .insert("worktree".into(), text(worktree.to_str().unwrap()));
            Ok(None)
        })
        .unwrap();
}

fn mark_reported(dir: &Path, task: &str) {
    let scoped = bind(&dir.join("projects").join(PROJECT));
    let row = scoped.get("tasks", task).unwrap().unwrap();
    let JsonValue::String(worker) = &row.fields["assignee"] else {
        panic!("worker assignment")
    };
    seed_review_worktree(dir, worker);
    scoped
        .update("tasks", task, None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields
                .entry("reportRevision".into())
                .or_insert_with(|| number(1));
            row.fields
                .entry("summary".into())
                .or_insert_with(|| text("done"));
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn wait_running(dir: &Path) -> bool {
    let start = std::time::Instant::now();
    while !runner_running(dir) && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(100));
    }
    runner_running(dir)
}

fn runner_auto_start(dir: &Path) -> Option<bool> {
    let store = bind(&dir.join("projects").join(PROJECT));
    let row = store.get("runner-control", PROJECT).unwrap()?;
    match row.fields.get("wanted") {
        Some(JsonValue::String(wanted)) => Some(wanted == "run"),
        _ => None,
    }
}

fn spawn_leader(dir: &Path) -> std::process::Output {
    run(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "leader",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "lead",
            "--task-title",
            "lead",
            "--task-text",
            "lead",
            "--actor",
            ACTOR,
        ],
    )
}

fn daemon_cmdline(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
        .unwrap_or_default()
        .replace('\0', " ")
}

#[test]
fn refused_command_starts_nothing() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    seed_idle_exited(dir);
    // The sender check refuses this spawn, so nothing is queued: the
    // idle-exited runner stays stopped and no start line is printed.
    let refused = run(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "worker",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "refused",
            "--task-title",
            "work",
            "--task-text",
            "do the thing",
            "--actor",
            "nobody",
        ],
    );
    assert!(
        !refused.status.success(),
        "the bad-actor spawn must be refused"
    );
    assert!(!runner_running(dir), "a refused command starts nothing");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !stderr.contains("started the runner") && !stderr.contains("start it by hand"),
        "a refused command prints no start line: {stderr}"
    );
}

#[test]
fn failed_retry_starts_nothing() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    // Only a FAILED message is retryable; retrying this QUEUED one fails
    // the transition, so the idle-exited runner stays stopped.
    seed_message_state(dir, "msg_queued_not_retryable", REVIEWER, "QUEUED", None);
    seed_idle_exited(dir);
    let retried = run(
        dir,
        &[
            "message",
            "retry",
            "msg_queued_not_retryable",
            "--actor",
            ACTOR,
        ],
    );
    assert!(
        !retried.status.success(),
        "retrying a queued message must fail"
    );
    assert!(!runner_running(dir), "a failed retry starts nothing");
    assert!(
        !String::from_utf8_lossy(&retried.stderr).contains("started the runner"),
        "a failed retry prints no start line"
    );
}

#[test]
fn queued_message_starts_runner_only_once() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    seed_failed_message(dir, "msg_once_first", REVIEWER);
    seed_idle_exited(dir);
    let first = run(
        dir,
        &["message", "retry", "msg_once_first", "--actor", ACTOR],
    );
    assert_restarted(dir, &first, "first retry");
    let pid = recorded_pid(dir).expect("the started daemon records its pid");
    // A second queued message is served by the running daemon: no second
    // runner is started and no start line is printed.
    seed_failed_message(dir, "msg_once_second", REVIEWER);
    let second = run(
        dir,
        &["message", "retry", "msg_once_second", "--actor", ACTOR],
    );
    assert!(
        second.status.success(),
        "second retry: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        recorded_pid(dir),
        Some(pid),
        "the same daemon still owns the project"
    );
    assert!(
        !String::from_utf8_lossy(&second.stderr).contains("started the runner"),
        "an already-running runner prints no start line"
    );
    stop_and_wait(dir);
}

#[test]
fn two_service_sets_each_start_only_their_own_runner() {
    let root_a = temp_root();
    let dir_a = root_a.path();
    let root_b = temp_root();
    let dir_b = root_b.path();
    seed_project(dir_a);
    seed_project(dir_b);
    // Each spawn composes its own service set against its own data dir;
    // each queued turn must start only its own project's runner.
    let spawned_a = spawn_leader(dir_a);
    assert_restarted(dir_a, &spawned_a, "spawn into A");
    let spawned_b = spawn_leader(dir_b);
    assert_restarted(dir_b, &spawned_b, "spawn into B");
    let pid_a = recorded_pid(dir_a).expect("A records its daemon");
    let pid_b = recorded_pid(dir_b).expect("B records its daemon");
    assert_ne!(pid_a, pid_b, "two projects run two daemons");
    let cmd_a = daemon_cmdline(pid_a);
    let cmd_b = daemon_cmdline(pid_b);
    let canon_a = std::fs::canonicalize(dir_a).unwrap();
    let canon_b = std::fs::canonicalize(dir_b).unwrap();
    assert!(
        cmd_a.contains(canon_a.to_str().unwrap()) && !cmd_a.contains(canon_b.to_str().unwrap()),
        "A's daemon serves A's data dir: {cmd_a}"
    );
    assert!(
        cmd_b.contains(canon_b.to_str().unwrap()) && !cmd_b.contains(canon_a.to_str().unwrap()),
        "B's daemon serves B's data dir: {cmd_b}"
    );
    stop_and_wait(dir_a);
    stop_and_wait(dir_b);
}

#[test]
fn user_stopped_runner_is_not_restarted_by_queue() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    let spawned = spawn_leader(dir);
    assert_restarted(dir, &spawned, "leader spawn");
    stop_by_decision(dir);
    assert_eq!(
        runner_auto_start(dir),
        Some(false),
        "runner stop sets the wish to stopped"
    );
    seed_failed_message(dir, "msg_after_user_stop", REVIEWER);
    let quiet = run(
        dir,
        &["message", "retry", "msg_after_user_stop", "--actor", ACTOR],
    );
    assert!(
        quiet.status.success(),
        "queueing still succeeds: {}",
        String::from_utf8_lossy(&quiet.stderr)
    );
    assert!(
        !runner_running(dir),
        "a user-stopped runner is not restarted by queueing"
    );
    assert!(
        !String::from_utf8_lossy(&quiet.stderr).contains("started the runner"),
        "a user-stopped runner prints no start line"
    );
    // A manual start re-arms automatic starts.
    let started = run(
        dir,
        &["runner", "start", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(
        started.status.success(),
        "runner start: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    assert!(wait_running(dir), "runner start leaves the runner running");
    assert_eq!(
        runner_auto_start(dir),
        Some(true),
        "runner start sets the wish back to run"
    );
    stop_and_wait(dir);
}

#[test]
fn dispatch_launch_legs_restart_an_idle_exited_runner() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    let leader = spawn_leader_id(dir);
    elect_leader(dir, &leader);
    let plan = plan_id(dir);
    stop_and_wait(dir);

    // Worker leg: begin_ask commits the task assignment message.
    seed_idle_exited(dir);
    let worker = run(
        dir,
        &[
            "dispatch",
            "launch",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--plan",
            &plan,
            "--role",
            "worker",
            "--name",
            "w",
            "--json",
        ],
    );
    assert_restarted(dir, &worker, "dispatch launch (worker leg)");
    let launched: serde_json::Value = serde_json::from_slice(&worker.stdout).unwrap();
    let task = launched["task_id"].as_str().unwrap().to_string();
    stop_and_wait(dir);
    mark_reported(dir, &task);

    // Reviewer leg: the review assignment commits its request message.
    seed_idle_exited(dir);
    let reviewer = run(
        dir,
        &[
            "dispatch",
            "launch",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--plan",
            &plan,
            "--role",
            "reviewer",
            "--json",
        ],
    );
    assert_restarted(dir, &reviewer, "dispatch launch (reviewer leg)");
    stop_and_wait(dir);
}

#[test]
fn stop_with_no_runner_alive_disables_autostart() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    seed_idle_exited(dir);
    assert!(!runner_running(dir), "no runner is alive");
    // The stop writes the intent even though there is nothing to stop.
    let stopped = run(
        dir,
        &["runner", "stop", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(
        stopped.status.success(),
        "stop with no runner alive still succeeds: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert_eq!(
        runner_auto_start(dir),
        Some(false),
        "stop records the stopped wish with no runner alive"
    );
    // A later queue starts nothing.
    seed_failed_message(dir, "msg_after_lonely_stop", REVIEWER);
    let quiet = run(
        dir,
        &[
            "message",
            "retry",
            "msg_after_lonely_stop",
            "--actor",
            ACTOR,
        ],
    );
    assert!(
        quiet.status.success(),
        "queueing still succeeds: {}",
        String::from_utf8_lossy(&quiet.stderr)
    );
    assert!(
        !runner_running(dir),
        "a later queue starts nothing after a lonely stop"
    );
    assert!(
        !String::from_utf8_lossy(&quiet.stderr).contains("started the runner"),
        "a later queue prints no start line after a lonely stop"
    );
}

#[test]
#[cfg(feature = "test-runtime")]
fn stop_during_ensure_wins_over_the_queued_start() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    seed_failed_message(dir, "msg_raced_retry", REVIEWER);
    seed_idle_exited(dir);
    let pause = dir.join("ensure-pause");
    std::fs::create_dir_all(&pause).unwrap();
    // Queue with the ensure paused before it obtains its launch epoch.
    let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["message", "retry", "msg_raced_retry", "--actor", ACTOR])
        .arg("--data-dir")
        .arg(dir)
        .env("WEFTON_TEST_RUNNER_ENSURE_PAUSE", &pause)
        .env("WEFTON_RUNNER_AUTO_START", "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !pause.join("paused").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the ensure pauses between its read and its start"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "the queueing command waits for release"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // A full user stop runs while the queue is paused: it returns before
    // the queue resumes, and no runner may run afterwards.
    let stopped = run(
        dir,
        &["runner", "stop", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(
        stopped.status.success(),
        "stop during the pause: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert_eq!(
        runner_auto_start(dir),
        Some(false),
        "the stop records the stopped wish"
    );
    std::fs::write(pause.join("release"), "go\n").unwrap();
    let queued = child.wait_with_output().unwrap();
    assert!(
        queued.status.success(),
        "the paused queue still commits: {}",
        String::from_utf8_lossy(&queued.stderr)
    );
    assert!(
        !runner_running(dir),
        "no runner runs after a stop that returned first"
    );
    assert!(
        !String::from_utf8_lossy(&queued.stderr).contains("started the runner"),
        "the raced ensure prints no start line"
    );
    // The store is back to stopped: nothing lingers for the next test.
    assert!(!runner_running(dir));
}

#[test]
fn service_stop_flag_keeps_auto_start() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    // With a live runner: stop with the flag, intent untouched.
    let spawned = spawn_leader(dir);
    assert!(
        spawned.status.success(),
        "spawn leader: {}",
        String::from_utf8_lossy(&spawned.stderr)
    );
    assert!(wait_running(dir), "the spawn started the runner");
    let stopped = run(
        dir,
        &[
            "runner",
            "stop",
            "--keep-auto-start",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
        ],
    );
    assert!(
        stopped.status.success(),
        "stop --keep-auto-start: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while runner_running(dir) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!runner_running(dir), "the flagged stop stopped the runner");
    assert_eq!(
        runner_auto_start(dir),
        Some(true),
        "stop --keep-auto-start leaves the wish at run"
    );
    let mut restarted = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "runner",
            "start",
            "--no-restart",
            "--daemon",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--data-dir",
        ])
        .arg(dir)
        .spawn()
        .unwrap();
    let reaper = std::thread::spawn(move || restarted.wait().unwrap());
    assert!(
        wait_running(dir),
        "the service starts again with the persisted wanted state"
    );
    let stopped = run(
        dir,
        &[
            "runner",
            "stop",
            "--keep-auto-start",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
        ],
    );
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert!(reaper.join().unwrap().success());

    // With no runner alive: the flag still leaves the intent alone, so a
    // later queue starts the runner (a restart leaves service as it was).
    let idle = run(
        dir,
        &[
            "runner",
            "stop",
            "--keep-auto-start",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
        ],
    );
    assert!(
        idle.status.success(),
        "idle stop --keep-auto-start: {}",
        String::from_utf8_lossy(&idle.stderr)
    );
    assert_eq!(
        runner_auto_start(dir),
        Some(true),
        "idle stop --keep-auto-start leaves the wish at run"
    );
    seed_failed_message(dir, "msg_after_kept_stop", REVIEWER);
    let queued = run(
        dir,
        &["message", "retry", "msg_after_kept_stop", "--actor", ACTOR],
    );
    assert_restarted(dir, &queued, "retry after stop --keep-auto-start");
    stop_and_wait(dir);
}

#[test]
fn stdio_queuing_command_starts_runner_once() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    let leader = spawn_leader_id(dir);
    elect_leader(dir, &leader);
    let plan = plan_id(dir);
    stop_and_wait(dir);
    seed_idle_exited(dir);
    // One tools/call through the stdio server queues a worker launch.
    let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["mcp", "--mcp-surface", "legacy"])
        .env("WEFTON_RUNNER_AUTO_START", "1")
        .arg("--data-dir")
        .arg(dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let frame = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "dispatch",
            "arguments": {
                "args": [
                    "launch", "--project", PROJECT, "--actor", ACTOR,
                    "--plan", plan, "--role", "worker", "--name", "w",
                ],
            },
        },
    });
    use std::io::Write;
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", frame).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let reply: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert!(
        reply.get("error").is_none(),
        "the stdio launch succeeds: {reply}"
    );
    assert!(wait_running(dir), "the stdio launch starts the runner");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr.matches("started the runner").count(),
        1,
        "one stdio command starts the runner once: {stderr}"
    );
    stop_and_wait(dir);
}

#[test]
#[cfg(feature = "test-runtime")]
fn a_review_record_that_fails_starts_no_runner() {
    // The record fails its loop step before the commit, so nothing is
    // recorded, nothing is queued, and the runner is not started.
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    // A worker spawn needs a sender: spawn the leader first, like the
    // queuing test does.
    let _ = spawn_leader_id(dir);
    let worker = run(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "worker",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "w",
            "--task-title",
            "repair",
            "--task-text",
            "repair the file",
            "--actor",
            ACTOR,
        ],
    );
    assert!(
        worker.status.success(),
        "spawn worker: {}",
        String::from_utf8_lossy(&worker.stderr)
    );
    let worker_id = {
        let scoped = bind(&dir.join("projects").join(PROJECT));
        scoped
            .list("agents", &|_| true)
            .unwrap()
            .into_iter()
            .find(|row| row.fields.get("role") == Some(&text("worker")))
            .expect("the spawn registered a worker")
            .id
    };
    seed_review_worktree(dir, &worker_id);
    // A fixture that puts a seat on a task names its start commit, as the
    // queuing test does; the store refuses a seat without one.
    let base = bind(&dir.join("projects").join(PROJECT))
        .get("agents", &worker_id)
        .unwrap()
        .unwrap()
        .fields["base"]
        .clone();
    put(
        &bind(&dir.join("projects").join(PROJECT)),
        "tasks",
        TASK,
        [
            ("projectId", text(PROJECT)),
            ("assignedBase", base),
            ("assignee", text(&worker_id)),
            ("state", text("REPORTED")),
            ("description", text("repair the file")),
            ("summary", text("original report")),
            ("reportRevision", number(1)),
            ("mod", wefton_mods::core::builtin_selection().to_json()),
        ],
    );
    let assigned = run(
        dir,
        &[
            "review",
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--reviewer",
            REVIEWER,
        ],
    );
    assert!(
        assigned.status.success(),
        "assign: {}",
        String::from_utf8_lossy(&assigned.stderr)
    );
    let request = serde_json::from_slice::<serde_json::Value>(&assigned.stdout).unwrap()
        ["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    stop_and_wait(dir);
    seed_idle_exited(dir);
    let recorded = run_with_env(
        dir,
        &[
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
            "FAIL",
            "--request",
            &request,
        ],
        &[("WEFTON_TEST_LOOP_SYNC_FAIL", "after_verdict")],
    );
    assert!(
        !recorded.status.success(),
        "the record fails before its commit"
    );
    let stderr = String::from_utf8_lossy(&recorded.stderr);
    assert!(
        stderr.contains("reason=loop_sync_failpoint"),
        "the failure is the loop sync: {stderr}"
    );
    assert!(
        !stderr.contains("started the runner"),
        "nothing was committed, so nothing is queued: {stderr}"
    );
    stop_and_wait(dir);
}

#[test]
fn a_daemon_start_without_an_actor_ends_the_stop() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    // A stop by decision on record (`runner stop` writing it is covered by
    // after_a_stop_queued_work_waits_and_the_leader_is_told_once).
    stop_by_decision(dir);
    // The person starts the daemon the natural way: no --actor, so the actor
    // defaults to the runner's own name. The command returns; the daemon it
    // started goes on.
    let typed = |words: &[&str]| {
        let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(words)
            .arg("--data-dir")
            .arg(dir)
            .env("WEFTON_RUNNER_AUTO_START", "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // The 200 ms poll below outlasts the orphan reaper's age gate: only
        // the note keeps the reaper from collecting the exited child first.
        let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
        let begin = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            if begin.elapsed() > Duration::from_secs(60) {
                child.kill().unwrap();
                panic!("{words:?} did not return");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned()
    };
    typed(&["runner", "start", "--project", PROJECT, "--daemon"]);
    let begin = std::time::Instant::now();
    while !runner_running(dir) && begin.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(runner_running(dir), "detached daemon did not come up");
    let stale = bind(&dir.join("projects").join(PROJECT))
        .get("runner-control", PROJECT)
        .unwrap()
        .is_some_and(|row| row.fields.get("wanted") == Some(&text("stopped")));
    assert!(!stale, "stop survived a default-actor daemon start");
    // A daemon that dies is not shown as running.
    let status = typed(&["runner", "status", "--project", PROJECT]);
    let pid: i32 = status
        .split("\"pid\":")
        .nth(1)
        .and_then(|rest| rest.split(&[',', '}'][..]).next())
        .and_then(|number| number.trim().parse().ok())
        .unwrap_or_else(|| panic!("no daemon pid in {status}"));
    assert!(pid > 1, "refusing to signal pid {pid} from {status}");
    let pid = pid as u32;
    // Pinned at discovery: the daemon is ended through its identity, never
    // by its bare number. Already dead reads as quiet (the premise below —
    // a dead daemon shown as died — holds either way).
    if let Some(started) = wefton_testkit::testproc::starttime_of(pid) {
        let canon = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        wefton_testkit::testproc::kill9_pinned(pid, started, &canon.to_string_lossy());
    }
    // Wait for the kernel to report the killed daemon gone or zombie/dead,
    // then check `runner status` once (no retry).
    let begin = std::time::Instant::now();
    let mut last_stat = String::new();
    let gone = loop {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(3) =>
            {
                break true;
            }
            Err(error) => {
                last_stat = format!("read error: {error}");
            }
            Ok(stat) => {
                let state = stat
                    .rsplit(')')
                    .next()
                    .and_then(|rest| rest.split_whitespace().next())
                    .unwrap_or("");
                if matches!(state, "Z" | "X" | "x") {
                    break true;
                }
                last_stat = stat;
            }
        }
        if begin.elapsed() >= Duration::from_secs(60) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        gone,
        "waited 60s for killed daemon pid {pid} to exit or become zombie/dead; last /proc/{pid}/stat: {last_stat}"
    );
    let status = typed(&["runner", "status", "--project", PROJECT]);
    assert!(
        status.contains("\"status\":\"died\"") && status.contains("\"alive\":false"),
        "{status}"
    );
    let store = bind(&dir.join("projects").join(PROJECT));
    let _ = store.delete("runner-start-lock", PROJECT, None);
}

#[test]
fn a_zombie_daemon_is_reported_as_died() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    let mut zombie = std::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    let zpid = zombie.id();
    let begin = std::time::Instant::now();
    let mut last_stat = String::new();
    let became_zombie = loop {
        let stat = std::fs::read_to_string(format!("/proc/{zpid}/stat")).unwrap_or_default();
        let state = stat
            .rsplit(')')
            .next()
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap_or("");
        if matches!(state, "Z" | "X" | "x") {
            break true;
        }
        last_stat = stat;
        if begin.elapsed() >= Duration::from_secs(60) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if !became_zombie {
        let _ = zombie.kill();
        let _ = zombie.wait();
        panic!(
            "waited 60s for child pid {zpid} to become zombie; last /proc/{zpid}/stat: {last_stat}"
        );
    }
    let store = bind(&dir.join("projects").join(PROJECT));
    put(
        &store,
        "runner-control",
        PROJECT,
        [
            ("wanted", text("run")),
            ("epoch", number(1)),
            ("holder_pid", number(u64::from(zpid))),
            ("holder_started_ms", JsonValue::Null),
            ("holder_started_at", text("2026-01-01T00:00:00.000Z")),
            ("holder_interval_ms", number(10_000)),
            ("holder_rounds_done", number(0)),
        ],
    );
    let output = run(dir, &["runner", "status", "--project", PROJECT]);
    let status = String::from_utf8_lossy(&output.stdout).into_owned();
    let _ = zombie.wait();
    assert!(
        output.status.success(),
        "runner status: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        status.contains("\"status\":\"died\"") && status.contains("\"alive\":false"),
        "expected zombie daemon pid {zpid} to report status=died alive=false, saw: {status}"
    );
}

/// A runner that went to sleep is woken by a
/// worker's own queued work — here the worker retrying its own failed
/// message. The wake runs as the runner itself, not as the worker.
/// (Refusing the worker's own actor in the service strands
/// it.)
#[test]
fn real_iso_worker_queued_work_restarts_an_idle_exited_runner() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    // A worker spawn needs a sender, so the leader comes first.
    let leader = run(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "leader",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "lead",
            "--task-title",
            "lead",
            "--task-text",
            "lead",
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &leader, "agent spawn (leader)");
    let elected: serde_json::Value = serde_json::from_slice(&leader.stdout).unwrap();
    let leader_id = elected["agentId"].as_str().unwrap().to_string();
    let worker = run(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "worker",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "w1",
            "--task-title",
            "work",
            "--task-text",
            "do the thing",
            "--from",
            &leader_id,
            "--actor",
            ACTOR,
        ],
    );
    // The leader's spawn already started the runner, so the worker's spawn
    // restarts nothing; it only has to succeed.
    assert!(
        worker.status.success(),
        "agent spawn (worker): {}",
        String::from_utf8_lossy(&worker.stderr)
    );
    let spawned: serde_json::Value = serde_json::from_slice(&worker.stdout).unwrap();
    let worker_id = spawned["agentId"].as_str().unwrap().to_string();
    stop_and_wait(dir);
    // The worker's own failed message (it is the sender), then an
    // idle-exited runner: the worker's retry must wake it.
    seed_failed_message_from(dir, "msg_failed_worker_retry_probe", &worker_id, &worker_id);
    seed_idle_exited(dir);
    let retried = run(
        dir,
        &[
            "message",
            "retry",
            "msg_failed_worker_retry_probe",
            "--actor",
            &format!("agent:{worker_id}"),
        ],
    );
    assert_restarted(dir, &retried, "message retry (worker as sender)");
}

#[test]
fn auto_start_off_by_environment_says_so() {
    // `WEFTON_RUNNER_AUTO_START=0` holds the runner off; the queuing
    // command says so on stderr instead of leaving queued work with no
    // word, and no runner starts.
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    let out = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "leader",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "lead",
            "--task-title",
            "lead",
            "--task-text",
            "lead",
            "--actor",
            ACTOR,
        ])
        .arg("--data-dir")
        .arg(dir)
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("WEFTON_RUNNER_AUTO_START=0"),
        "the override must be named: {stderr}"
    );
    assert!(!runner_running(dir), "no runner starts under =0");
}

fn seed_failed_message_from(dir: &Path, id: &str, from: &str, to: &str) {
    let body = JsonValue::Object([("text".to_string(), text("do the thing"))].into());
    put(
        &bind(&dir.join("projects").join(PROJECT)),
        "messages",
        id,
        [
            ("schema_version", text("1")),
            ("message_id", text(id)),
            ("project_id", text(PROJECT)),
            ("from", text(from)),
            ("to", text(to)),
            ("type", text("TASK_ASSIGN")),
            ("body", body),
            ("idempotency_key", text("retry-probe-key-worker")),
            ("priority", text("normal")),
            ("delivery_state", text("FAILED")),
            ("seq", number(9)),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", text("failed")),
            ("response_required", JsonValue::Bool(true)),
        ],
    );
}

/// A new task and a new message each restart an
/// idle-exited runner by themselves.
#[test]
fn livefinde_f13_task_create_and_message_send_restart() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    let leader = run(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "leader",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "lead",
            "--task-title",
            "lead",
            "--task-text",
            "lead",
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &leader, "agent spawn (leader)");
    stop_and_wait(dir);
    let spawned = run(
        dir,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--role",
            "worker",
            "--runtime",
            "openai.codex",
            "--model",
            "gpt-5.6-terra",
            "--effort",
            "high",
            "--name",
            "w1",
            "--task-title",
            "work",
            "--task-text",
            "do the thing",
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &spawned, "agent spawn (worker)");
    let spawned_json: serde_json::Value = serde_json::from_slice(&spawned.stdout).unwrap();
    let worker_id = spawned_json["agentId"].as_str().unwrap().to_string();
    stop_and_wait(dir);

    // A new message restarts it.
    seed_idle_exited(dir);
    let sent = run(
        dir,
        &[
            "message",
            "send",
            &worker_id,
            "fresh work",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &sent, "message send");
    stop_and_wait(dir);

    // A new task restarts it.
    seed_idle_exited(dir);
    let brief = dir.join("brief-f13.md");
    std::fs::write(
        &brief,
        "goal: edit file\nacceptance: ok\nconstraints: local\n",
    )
    .unwrap();
    let created = run(
        dir,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "f13-restart",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
        ],
    );
    assert_restarted(dir, &created, "task create");
    stop_and_wait(dir);
}

/// `runner start` says how long it stays, and after an
/// idle exit `runner status` says when and why it ended and how to
/// start it again.
#[test]
fn livefinde_f13_start_names_stay_and_status_names_end() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    let started = run(
        dir,
        &["runner", "start", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(
        started.status.success(),
        "runner start: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    let line = String::from_utf8_lossy(&started.stdout).into_owned();
    assert!(
        line.contains("exits after 10 minutes without work"),
        "start says how long it stays: {line}"
    );
    stop_by_decision(dir);

    // A retiring record an idle exit left: ended 07:48 UTC after the
    // ten-minute window, no holder anymore.
    let store = bind(&dir.join("projects").join(PROJECT));
    let _ = store.delete("runner-control", PROJECT, None);
    put(
        &store,
        "runner-control",
        PROJECT,
        [
            ("wanted", text("run")),
            ("epoch", number(7)),
            ("holder_pid", JsonValue::Null),
            ("retiring_pid", number(424242)),
            ("holder_started_ms", JsonValue::Null),
            ("holder_end", text("orderly")),
            ("holder_idle_window_ms", number(600_000)),
            ("holder_last_alive_ms", number(1798530480000)),
        ],
    );
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["runner", "status", "--project", PROJECT, "--actor", ACTOR])
        .arg("--data-dir")
        .arg(dir)
        .env("WEFTON_LANG", "en")
        .env("TZ", "UTC")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "runner status: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let body = String::from_utf8_lossy(&output.stdout).into_owned();
    let restart = wefton_foundation::next_command::PrintedCommand::wefton(&["runner", "start"])
        .flag("project", PROJECT)
        .flag("actor", ACTOR)
        .flag("data-dir", dir.to_str().unwrap())
        .to_string();
    assert!(
        body.contains("ended at 07:48 after 10 minutes without work")
            && body.contains(&format!("starts again with `{restart}`"))
            && body.contains(&format!("用 `{restart}`")),
        "status says when and why it ended and how to start it: {body}"
    );
}

/// Without a systemd user manager `runner start` detaches and says
/// so: no restart after a crash or a reboot. The seams below only hide
/// the manager's programs; everything else is the production path.
/// Needs the `test-runtime` hooks in the driven binary (it answers the
/// planted `WEFTON_TEST_SYSTEMD_RUN`/`WEFTON_TEST_SYSTEMCTL` only then;
/// without them the real manager is used and nothing detaches), so the
/// test exists only with it.
#[cfg(feature = "test-runtime")]
#[test]
fn runner_start_without_user_manager_says_it_is_detached() {
    let root = temp_root();
    seed_project(root.path());
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["runner", "start", "--project", PROJECT, "--actor", ACTOR])
        .arg("--data-dir")
        .arg(root.path())
        .env(
            "WEFTON_TEST_SYSTEMD_RUN",
            root.path().join("no-systemd-run"),
        )
        .env("WEFTON_TEST_SYSTEMCTL", root.path().join("no-systemctl"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    for expected in [
        "no systemd user manager",
        "starts detached",
        "will not restart after a crash or a reboot",
        "使用者管理員",
        "當機或重開機後",
    ] {
        assert!(
            stderr.contains(expected),
            "missing {expected:?} in {stderr:?}"
        );
    }
}
