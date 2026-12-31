//! ACCEPTANCE:
//! On Windows `agent ask --run` runs a real turn through the installed binary
//! (no `windows_turns_not_available`); `agent set-model`, `agent resume` and
//! `agent retire` change the stored agent and read it back; a stale leader
//! lease or a bad actor is refused with no launch and no state change; after
//! a runner restart the stored model and resume state read back unchanged.
#![cfg(windows)]

use crate::win_runner_01a_acceptance::fixture::*;
use serde_json::Value;
use wefton_foundation::core_error::JsonValue;

const LIVE: &str = "2099-01-01T00:00:00.000Z";
const STALE: &str = "2020-01-01T00:00:00.000Z";

fn json_lines(output: &std::process::Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn stored(fx: &Fixture, id: &str) -> std::collections::BTreeMap<String, JsonValue> {
    fx.get("agents", id).expect("stored agent").fields
}

fn field(fields: &std::collections::BTreeMap<String, JsonValue>, key: &str) -> JsonValue {
    fields.get(key).cloned().unwrap_or(JsonValue::Null)
}

fn ask_args<'a>(actor: &'a str, text: &'a str) -> Vec<&'a str> {
    vec![
        "agent",
        "ask",
        "--run",
        "--project",
        PROJECT,
        "--agent",
        WORKER,
        "--task",
        TASK,
        "--task-text",
        text,
        "--actor",
        actor,
    ]
}

/// Runs git in `dir`; the fixture repository needs one commit.
fn git(dir: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `agent ask --run` runs one real turn on Windows and prints the ask line,
/// the turn events and the outcome; the reply is recorded once. The asked
/// worker is spawned the way a real install does it (its own private writer
/// copy and a task with a report revision), because a task-bound turn must
/// pass the Windows writer hand-off before it launches.
#[test]
fn agent_ask_run_runs_a_real_turn() {
    let fx = Fixture::new("");
    fx.seed_lease(LIVE);
    git(&fx.work, &["init", "-q", "-b", "main"]);
    git(&fx.work, &["config", "user.name", "Fixture"]);
    git(
        &fx.work,
        &["config", "user.email", "fixture@example.invalid"],
    );
    git(&fx.work, &["config", "core.autocrlf", "false"]);
    git(&fx.work, &["add", "-A"]);
    git(&fx.work, &["commit", "-q", "-m", "fixture start"]);
    let spawned = fx.run(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--from",
        LEADER,
        "--name",
        "asked-worker",
        "--role",
        "worker",
        "--runtime",
        RUNTIME,
        "--model",
        MODEL,
        "--effort",
        "high",
        "--task-title",
        "asked task",
        "--task-text",
        "please run the fixture turn",
    ]);
    assert_eq!(spawned.status.code(), Some(0), "{}", describe(&spawned));
    let made = json_lines(&spawned).pop().expect("spawn line");
    let agent = made["agentId"].as_str().expect("agentId").to_owned();
    let task = made["taskId"].as_str().expect("taskId").to_owned();
    let JsonValue::String(copy) = field(&stored(&fx, &agent), "worktree") else {
        panic!("the spawned worker has no private copy: {made}");
    };
    assert_ne!(std::path::Path::new(&copy), fx.work.as_path());
    // The fixture runtime writes its trace in its working folder, which is
    // the worker's private copy.
    let trace = || -> Vec<Value> {
        std::fs::read_to_string(std::path::Path::new(&copy).join("runtime-trace.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    };
    let turn_starts = || {
        trace()
            .iter()
            .filter(|line| line["method"] == "turn/start")
            .count()
    };
    assert_eq!(turn_starts(), 0, "spawn ran a turn: {:?}", trace());
    let runs_before = fx.list("runs").len();

    let output = fx.run(&[
        "agent",
        "ask",
        "--run",
        "--project",
        PROJECT,
        "--agent",
        &agent,
        "--task",
        &task,
        "--tier",
        "T3",
        "--actor",
        ACTOR,
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!all.contains("windows_turns_not_available"), "{all}");
    let lines = json_lines(&output);
    assert_eq!(lines.first().unwrap()["agentId"], agent.as_str(), "{all}");
    assert_eq!(lines.last().unwrap()["exit_code"], 0, "{all}");
    assert_eq!(turn_starts(), 1, "{:?}", trace());
    assert_eq!(fx.replies(), 1);
    // The turn ran exactly the asked message, in the run the ask created
    // (not the worker's older queued task message).
    let asked = lines.first().unwrap();
    let started_with = |text: &str| {
        trace()
            .iter()
            .filter(|line| line["method"] == "turn/start" && line.to_string().contains(text))
            .count()
    };
    assert_eq!(
        started_with("please run the fixture turn"),
        1,
        "{:?}",
        trace()
    );
    let run_id = asked["runId"].as_str().expect("runId").to_owned();
    // The turn ran in the run the ask created: no second run was opened.
    let runs = fx.list("runs");
    assert!(
        runs.iter()
            .any(|row| field(&row.fields, "runId") == JsonValue::String(run_id.clone())),
        "the ask's run record: {runs:?}"
    );
    assert_eq!(
        runs.len(),
        runs_before + 1,
        "the turn opened its own run instead of the ask's: {runs:?}"
    );
    for pid in trace().iter().filter_map(|line| line["pid"].as_u64()) {
        assert!(
            !observe::alive(pid as u32),
            "runtime pid {pid} left running"
        );
    }
    let carrying = |text: &str| {
        trace()
            .iter()
            .filter(|line| line["method"] == "turn/start" && line.to_string().contains(text))
            .count()
    };
    // The ask's message was consumed by its turn: a runner round may run the
    // worker's other queued work, but never the asked message again, and no
    // message reaches the runtime twice.
    let round = fx.run(&[
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ]);
    assert_eq!(round.status.code(), Some(0), "{}", describe(&round));
    assert_eq!(carrying("please run the fixture turn"), 1, "{:?}", trace());
    assert!(
        carrying("please run the fixture turn") <= 1,
        "{:?}",
        trace()
    );
    assert_eq!(fx.replies(), turn_starts(), "{:?}", trace());
}

/// `agent ask --run` refused before its turn is sent commits nothing: no
/// ask, run or message is left for a runner, and the refusal is the only
/// line (no ask success line beside it).
#[test]
fn ask_run_refusals_commit_nothing_and_print_only_the_refusal() {
    let fx = Fixture::new("");
    fx.seed_lease(LIVE);
    let footprint = fx.footprint();
    let only_refusal = |output: &std::process::Output| {
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("\"runId\"") && !stdout.contains("\"agentId\""),
            "a success line was printed beside the refusal: {}",
            describe(output)
        );
    };
    // Another session holds the data root's session scope.
    {
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(fx.root.join(".wefton-windows-session.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        let output = fx.run(&ask_args(ACTOR, "scope held"));
        assert_bilingual_refusal(&output, "windows_session_scope_locked");
        only_refusal(&output);
        assert_eq!(fx.footprint(), footprint, "a refused ask wrote state");
    }
    // An unavailable model is refused before the ask is queued.
    let mut differing = ask_args(ACTOR, "other model");
    differing.extend(["--model", "not-in-the-catalog"]);
    let output = fx.run(&differing);
    assert_bilingual_refusal(&output, "model_unknown");
    only_refusal(&output);
    assert_eq!(fx.footprint(), footprint, "a refused ask wrote state");
    // The data folder holds no Codex sign-in approval.
    let approval = fx.root.join("windows-switch-codex.json");
    std::fs::rename(&approval, approval.with_extension("moved")).unwrap();
    let output = fx.run(&ask_args(ACTOR, "no login"));
    assert_bilingual_refusal(&output, "login_missing");
    only_refusal(&output);
    assert_eq!(fx.footprint(), footprint, "a refused ask wrote state");
    assert!(fx.launches().is_empty(), "a refused ask launched a runtime");
}

/// `set-model`, `resume` and `retire` change the stored agent; each output
/// equals the stored value read back, and a runner restart in between
/// changes none of it.
#[test]
fn set_model_resume_and_retire_read_back_the_stored_state() {
    let fx = Fixture::new("");
    fx.seed_lease(LIVE);

    let output = fx.run(&[
        "agent",
        "set-model",
        WORKER,
        "--model",
        MODEL_ALT,
        "--effort",
        "low",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    let shown = json_lines(&output).pop().expect("set-model output");
    let agent = stored(&fx, WORKER);
    assert_eq!(field(&agent, "modelId"), text(MODEL_ALT));
    assert_eq!(field(&agent, "effort"), text("low"));
    assert_eq!(shown["modelId"], MODEL_ALT, "{shown}");
    assert_eq!(shown["effort"], "low", "{shown}");

    fx.patch(
        "agents",
        WORKER,
        [
            ("paused", JsonValue::Bool(true)),
            ("consecutiveFailures", number(3)),
        ],
    );
    let output = fx.run(&[
        "agent",
        "resume",
        WORKER,
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    let shown = json_lines(&output).pop().expect("resume output");
    let agent = stored(&fx, WORKER);
    assert_eq!(field(&agent, "paused"), JsonValue::Bool(false));
    assert_eq!(field(&agent, "consecutiveFailures"), number(0));
    assert_eq!(shown["paused"], false, "{shown}");
    assert_eq!(shown["consecutiveFailures"], 0, "{shown}");
    assert_eq!(shown["agentId"], WORKER, "{shown}");

    // Restart boundary: two runner rounds (each a separate runner process)
    // leave the stored model and resume state as they were.
    let agent_before = stored(&fx, WORKER);
    for _ in 0..2 {
        let round = fx.run(&[
            "runner",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
        ]);
        assert_eq!(round.status.code(), Some(0), "{}", describe(&round));
    }
    let agent_after = stored(&fx, WORKER);
    for key in [
        "modelId",
        "effort",
        "modelSelection",
        "paused",
        "consecutiveFailures",
    ] {
        assert_eq!(field(&agent_after, key), field(&agent_before, key), "{key}");
    }
    // The same commands after the restart read back the same stored state.
    let again = fx.run(&[
        "agent",
        "set-model",
        WORKER,
        "--model",
        MODEL_ALT,
        "--effort",
        "low",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ]);
    assert_eq!(again.status.code(), Some(0), "{}", describe(&again));
    assert_eq!(json_lines(&again).pop().unwrap()["modelId"], MODEL_ALT);
    let resumed = fx.run(&[
        "agent",
        "resume",
        WORKER,
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ]);
    assert_eq!(resumed.status.code(), Some(0), "{}", describe(&resumed));
    assert_eq!(json_lines(&resumed).pop().unwrap()["paused"], false);
    assert_eq!(field(&stored(&fx, WORKER), "modelId"), text(MODEL_ALT));

    let output = fx.run(&[
        "agent",
        "retire",
        WORKER,
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    let shown = json_lines(&output).pop().expect("retire output");
    assert_eq!(shown["status"], "RETIRED", "{shown}");
    assert_eq!(field(&stored(&fx, WORKER), "status"), text("RETIRED"));

    // A retired agent takes no turn and no model change.
    let footprint = fx.footprint();
    let ask = fx.run(&ask_args(ACTOR, "after retirement"));
    assert_bilingual_refusal(&ask, "agent_retired");
    let set = fx.run(&[
        "agent",
        "set-model",
        WORKER,
        "--model",
        MODEL,
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ]);
    assert_bilingual_refusal(&set, "agent_retired");
    assert_eq!(fx.footprint(), footprint);
    assert!(fx.launches().is_empty());
}

/// A stale leader lease or a bad actor is refused with one bilingual line, in
/// text and in JSON with the same reason; nothing is launched or written.
#[test]
fn stale_lease_or_bad_actor_is_refused_without_launch_or_change() {
    let fx = Fixture::new("");
    fx.seed_lease(STALE);
    let worker = format!("agent:{WORKER}");
    let leader = format!("agent:{LEADER}");
    let footprint = fx.footprint();
    let cases: Vec<(Vec<&str>, &str)> = vec![
        // No sender: the leader's lease is stale, so nobody may send the ask.
        (ask_args(ACTOR, "stale lease"), "ask_sender_unresolved"),
        // A worker agent may not ask on this path.
        (ask_args(&worker, "bad actor"), "ask_actor_not_human"),
        // Model, resume and retire changes need the live leader.
        (
            vec![
                "agent",
                "set-model",
                WORKER,
                "--model",
                MODEL_ALT,
                "--project",
                PROJECT,
                "--actor",
                &leader,
            ],
            "leader_required",
        ),
        (
            vec![
                "agent",
                "resume",
                WORKER,
                "--project",
                PROJECT,
                "--actor",
                &worker,
            ],
            "leader_required",
        ),
        (
            vec![
                "agent",
                "retire",
                LEADER,
                "--project",
                PROJECT,
                "--actor",
                &worker,
            ],
            "leader_required",
        ),
        // A leader agent whose lease is stale acts as nobody: it may not run
        // or read the runner, ask, or retire.
        (
            vec![
                "runner",
                "run",
                "--once",
                "--project",
                PROJECT,
                "--actor",
                &leader,
            ],
            "runner_actor_not_main",
        ),
        (
            vec!["runner", "status", "--project", PROJECT, "--actor", &leader],
            "runner_read_forbidden",
        ),
        (ask_args(&leader, "stale leader"), "leader_lease_not_live"),
        (
            vec![
                "agent",
                "retire",
                WORKER,
                "--project",
                PROJECT,
                "--actor",
                &leader,
            ],
            "leader_required",
        ),
    ];
    for (args, reason) in cases {
        for json in [false, true] {
            let mut argv = args.clone();
            if json {
                argv.push("--json");
            }
            let output = fx.run(&argv);
            assert_bilingual_refusal(&output, reason);
        }
    }
    assert_eq!(fx.footprint(), footprint, "a refused command wrote state");
    assert!(
        fx.launches().is_empty(),
        "a refused command launched a runtime"
    );
    assert!(fx.runner_record().is_none());
}
