//! ACCEPTANCE:
//!
//! The stored probe levels rule at spawn AND at the turn, through the
//! real entries (`agent spawn`, `session run --once`, `agent set-model`,
//! `models list`): a stand-in program with the Grok profile
//! (`model_setting`, no listed levels) and one with the Copilot profile
//! (`set_config_option`) run a stored-only level, and refusals name the
//! same sentence at spawn and at the turn.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;

use super::acp_g15_e2e_fake_acceptance as g15;

/// The seeded project id (the shared seed writes this row; each test owns
/// its data dir, so sharing the value is safe).
const PROJECT: &str = "project_11111111111111111111111111111111";

fn digest_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) struct Fixture {
    _temp: tempfile::TempDir,
    pub(super) dir: PathBuf,
    pub(super) data: PathBuf,
    home: PathBuf,
    cli: PathBuf,
}

impl Fixture {
    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut cmd = wefton_testkit::command_from(&self.cli);
        cmd.env_clear();
        cmd.env(super::harness::ext::RUNNER_AUTO_START_ENV, "0");
        cmd.env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&self.dir)
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&self.data);
        if args != ["status"]
            && args.first() != Some(&"doctor")
            && args.first() != Some(&"models")
            && !args.starts_with(&["skill", "list"])
        {
            cmd.args(["--actor", "human:tester"]);
        }
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        cmd
    }

    fn call(&self, args: &[&str]) -> std::process::Output {
        let o = super::harness::ext::run_command_timeout(
            &mut self.command(args),
            Duration::from_secs(180),
        )
        .unwrap();
        println!(
            "{args:?} {} {} {}",
            o.status,
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        o
    }

    pub(super) fn run(&self, args: &[&str]) -> Value {
        let o = self.call(args);
        assert!(o.status.success(), "{args:?}: {o:?}");
        serde_json::from_slice::<Value>(&o.stdout)
            .or_else(|_| {
                serde_json::from_slice::<Value>(
                    o.stdout
                        .trim_ascii_end()
                        .rsplit(|b| *b == b'\n')
                        .next()
                        .unwrap(),
                )
            })
            .unwrap()
    }

    fn refuse(&self, args: &[&str]) -> String {
        let o = self.call(args);
        assert!(!o.status.success(), "{args:?}: {o:?}");
        String::from_utf8_lossy(&o.stderr).into_owned()
    }

    pub(super) fn replies(&self) -> Vec<String> {
        let mut services = g15::compose(&self.data);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let out: Vec<String> = store
            .list("reply-settlements", &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.fields.get("reply") {
                Some(JsonValue::String(reply)) => Some(reply.clone()),
                _ => None,
            })
            .collect();
        g15::close(&mut services);
        out
    }

    fn trace(&self, runtime: &str) -> String {
        std::fs::read_to_string(
            self.data
                .join("logins/community")
                .join(runtime)
                .join("methods"),
        )
        .unwrap_or_default()
    }
}

/// A community stand-in whose manifest carries one shipped profile's
/// effort shape, with the probe-stored levels in the model policy.
pub(super) fn fixture(
    short: &str,
    models: Value,
    effort: Value,
    stored: &[&str],
    flags: &[&str],
) -> Fixture {
    // Like the community e2e this builds on, a working native Bubblewrap
    // is required (the seed below panics without one).
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_path_buf();
    let data = dir.join("data");
    let home = dir.join("home");
    let repo = dir.join("repo");
    for p in [&data, &home, &repo, &home.join(format!(".{short}"))] {
        std::fs::create_dir(p).unwrap();
    }
    if let Some(copy) = std::env::var_os("WEFTON_TEST_FIXTURE_DB") {
        std::fs::copy(copy, data.join("wefton.db")).unwrap();
    }
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    g15::seed_project_state(&data, &repo, 600_000);
    let cli: PathBuf = std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into())
        .into();
    let bin = dir.join("wefton-fake-acp");
    std::fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &bin).unwrap();
    let runtime = format!("unverified.{short}");
    let args: Vec<&str> = [&["--trace-methods"], flags, &["effort"]].concat();
    let manifest = serde_json::json!({
        "schema": 1, "id": runtime, "tier": "community",
        "display_name": "R9", "vendor": "R9",
        "legacy_ids": [short], "agent_names": ["fake-acp"],
        "launch": {
            "command": "wefton-fake-acp",
            "args": args,
            "env": {}, "secret_env": [], "pinned_files": [],
            "version": {"args": ["--version"], "pattern": "(\\d+\\.\\d+\\.\\d+)", "supported": ">=0.1.0"},
            "acp_protocol_versions": [1], "protocol_id": Value::Null
        },
        "login": {
            "linux": {"mode": "in_place", "dir": format!("~/.{short}"), "env": {}},
            "windows": {"mode": "in_place", "dir": format!("~/.{short}"), "env": {}},
            "check": {"command": "demo", "args": ["status"]},
            "hint": "Run demo login."
        },
        "session": {"second_prompt": "queue", "steer": "none", "resume": "server"},
        "models": models, "effort": effort,
        "usage": {"turn": [], "quota": []},
        "isolation": {"mode": "inherited"},
        "instructions": "demo",
        "capabilities": {"mcp": "none", "resume": true},
        "limits": {"allow_network": false, "allow_host_exec": false},
        "terms": Value::Null, "verified": Value::Null
    });
    std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    let hash = digest_bytes(&std::fs::read(&bin).unwrap());
    let fx = Fixture {
        _temp: temp,
        dir: dir.clone(),
        data,
        home,
        cli,
    };
    fx.run(&[
        "runtime",
        "community",
        "add",
        "--manifest",
        "manifest.json",
        "--runtime-binary",
        bin.to_str().unwrap(),
        "--pin-sha256",
        &hash,
        "--accept-unverified",
    ]);
    // What the probe stored: the same document the maintenance sync
    // writes, through the same parser and decoder.
    let mut services = g15::compose(&fx.data);
    let state = services.state_inputs().unwrap().state.clone();
    let _ = state.store().delete("model-policy", "policy", None);
    let policy = serde_json::json!({
        "revision": 1,
        "catalog": [{
            "cli": short,
            "model": "m-a",
            "cliId": "m-a",
            "efforts": stored,
        }],
        "assignments": {"leader": null},
        "agentOverrides": {}
    });
    let JsonValue::Object(fields) =
        wefton_storage::st_state_files::parse_json_text(&policy.to_string()).unwrap()
    else {
        unreachable!()
    };
    state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields,
            },
        )
        .unwrap();
    g15::close(&mut services);
    // The leader is the person's own agent: seated directly, then
    // elected, then the worker spawns with --from.
    g15::seat_leader(&fx.data, PROJECT, &runtime);
    let acquired = fx.run(&["leader", "acquire", "--project", PROJECT]);
    assert_eq!(acquired["leaderId"].as_str().unwrap(), g15::SEAT_LEADER);
    fx
}

fn grok_fixture() -> (Fixture, String) {
    let fx = fixture(
        "r9grok",
        serde_json::json!({"kind": "set_config_option", "key": "model"}),
        serde_json::json!({
            "apply": {"kind": "model_setting", "key": "reasoning_effort"},
            "levels": []
        }),
        &["low", "medium", "turbo"],
        &[],
    );
    (fx, "unverified.r9grok".to_owned())
}

fn copilot_fixture() -> (Fixture, String) {
    let fx = fixture(
        "r9copilot",
        serde_json::json!({"kind": "set_config_option", "key": "model"}),
        serde_json::json!({
            "apply": {"kind": "set_config_option", "key": "reasoning_effort"},
            "levels": ["minimal", "low", "medium", "high", "xhigh"]
        }),
        &["low", "medium", "turbo"],
        &[],
    );
    (fx, "unverified.r9copilot".to_owned())
}

fn spawn(name: &str, runtime: &str, model: &str, effort: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "agent".to_owned(),
        "spawn".to_owned(),
        "--project".to_owned(),
        PROJECT.to_owned(),
        "--name".to_owned(),
        name.to_owned(),
        "--role".to_owned(),
        "worker".to_owned(),
        "--runtime".to_owned(),
        runtime.to_owned(),
        "--model".to_owned(),
        model.to_owned(),
    ];
    if let Some(level) = effort {
        args.extend(["--effort".to_owned(), level.to_owned()]);
    }
    args.extend([
        "--task-title".to_owned(),
        "test".to_owned(),
        "--task-text".to_owned(),
        "Reply OK".to_owned(),
        "--from".to_owned(),
        g15::SEAT_LEADER.to_owned(),
    ]);
    args
}

pub(super) fn spawn_ok(
    fx: &Fixture,
    name: &str,
    runtime: &str,
    model: &str,
    effort: Option<&str>,
) -> Value {
    let args = spawn(name, runtime, model, effort);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    fx.run(&refs)
}

fn turn(agent: &str, run_id: &str) -> Vec<String> {
    vec![
        "session".to_owned(),
        "run".to_owned(),
        "--once".to_owned(),
        "--write".to_owned(),
        "--project".to_owned(),
        PROJECT.to_owned(),
        "--agent".to_owned(),
        agent.to_owned(),
        "--run-id".to_owned(),
        run_id.to_owned(),
    ]
}

pub(super) fn turn_ok(fx: &Fixture, agent: &str, run_id: &str, extra: &[&str]) -> Value {
    let mut args = turn(agent, run_id);
    args.extend(extra.iter().map(|word| (*word).to_owned()));
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    fx.run(&refs)
}

pub(super) fn ask_ok(fx: &Fixture, agent: &str, task: &str) -> Value {
    fx.run(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--agent",
        agent,
        "--task",
        task,
        "--from",
        g15::SEAT_LEADER,
    ])
}

pub(super) fn agent_of(worker: &Value) -> String {
    worker["agentId"].as_str().unwrap().to_owned()
}

pub(super) fn run_of(worker: &Value) -> String {
    worker["runId"].as_str().unwrap().to_owned()
}

pub(super) fn task_of(worker: &Value) -> String {
    worker["taskId"].as_str().unwrap().to_owned()
}

#[test]
fn real_iso_live_effort_r9_session_run_grok_stored_turbo_set_model_continue_resume() {
    let (fx, runtime) = grok_fixture();
    // The seat spawns with the stored-only level; the turn RUNS, and the
    // stand-in receives turbo as a session setting of the model.
    let worker = spawn_ok(&fx, "demo", &runtime, "m-a", Some("turbo"));
    let (agent, task) = (agent_of(&worker), task_of(&worker));
    turn_ok(&fx, &agent, &run_of(&worker), &[]);
    assert!(
        fx.replies().iter().any(|reply| reply.contains("m-a-turbo")),
        "the stand-in never received turbo as a model setting: {:?}",
        fx.replies()
    );
    // The list shows the same facts the turn judged.
    let listed = fx.run(&["models", "list"]);
    let row = listed["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["model"] == "m-a")
        .unwrap();
    assert_eq!(
        row["efforts"],
        serde_json::json!(["low", "medium", "turbo"])
    );
    // set-model to another probed level: the next turn runs with it.
    fx.run(&["agent", "set-model", &agent, "--effort", "medium"]);
    let next = ask_ok(&fx, &agent, &task);
    turn_ok(&fx, &agent, next["runId"].as_str().unwrap(), &[]);
    assert!(
        fx.replies()
            .iter()
            .any(|reply| reply.contains("m-a-medium")),
        "the stand-in never received medium: {:?}",
        fx.replies()
    );
    // Continue resumes the server session and runs.
    let again = ask_ok(&fx, &agent, &task);
    turn_ok(
        &fx,
        &agent,
        again["runId"].as_str().unwrap(),
        &["--context", "continue"],
    );
    assert!(
        fx.trace(&runtime).contains("session/load"),
        "no resume: {}",
        fx.trace(&runtime)
    );
    // Resume with a switched effort runs too.
    fx.run(&["agent", "set-model", &agent, "--effort", "low"]);
    let resumed = ask_ok(&fx, &agent, &task);
    let saw_low = || {
        fx.replies()
            .iter()
            .any(|reply| reply.contains(r#""value":"m-a-low""#))
    };
    assert!(!saw_low(), "low was already sent before the switch");
    turn_ok(
        &fx,
        &agent,
        resumed["runId"].as_str().unwrap(),
        &["--context", "continue"],
    );
    assert!(
        saw_low(),
        "continued turn did not send low: {:?}",
        fx.replies()
    );
    // A level in no live list is refused at spawn AND at the turn with
    // the same sentence.
    let spawn_args = spawn("other", &runtime, "m-a", Some("ultra"));
    let refs: Vec<&str> = spawn_args.iter().map(String::as_str).collect();
    let at_spawn = fx.refuse(&refs);
    assert!(at_spawn.contains("effort_not_supported"), "{at_spawn}");
    assert!(
        at_spawn.contains("Unsupported runtime effort"),
        "{at_spawn}"
    );
    let other = ask_ok(&fx, &agent, &task);
    let mut run_args = turn(&agent, other["runId"].as_str().unwrap());
    run_args.extend(["--effort".to_owned(), "ultra".to_owned()]);
    let refs: Vec<&str> = run_args.iter().map(String::as_str).collect();
    let at_turn = fx.refuse(&refs);
    assert!(at_turn.contains("effort_not_supported"), "{at_turn}");
    assert!(at_turn.contains("Unsupported runtime effort"), "{at_turn}");
    // No stored levels: Grok without any list names the version and the
    // probe, at spawn and at the turn alike.
    let plain_args = spawn("plain", &runtime, "m-b", Some("low"));
    let refs: Vec<&str> = plain_args.iter().map(String::as_str).collect();
    let spawn_plain = fx.refuse(&refs);
    assert!(
        spawn_plain.contains("effort_not_supported"),
        "{spawn_plain}"
    );
    assert!(
        spawn_plain.contains("wefton maintenance --only models"),
        "{spawn_plain}"
    );
    let bare = spawn_ok(&fx, "bare", &runtime, "m-b", None);
    let mut run_bare = turn(&agent_of(&bare), &run_of(&bare));
    run_bare.extend(["--effort".to_owned(), "low".to_owned()]);
    let refs: Vec<&str> = run_bare.iter().map(String::as_str).collect();
    let turn_plain = fx.refuse(&refs);
    assert!(turn_plain.contains("effort_not_supported"), "{turn_plain}");
    assert!(
        turn_plain.contains("wefton maintenance --only models"),
        "{turn_plain}"
    );
}

#[test]
fn real_iso_live_effort_r9_session_run_copilot_manifest_and_refusals() {
    let (fx, runtime) = copilot_fixture();
    let worker = spawn_ok(&fx, "demo", &runtime, "m-a", Some("turbo"));
    let (agent, task) = (agent_of(&worker), task_of(&worker));
    turn_ok(&fx, &agent, &run_of(&worker), &[]);
    assert!(
        fx.replies().iter().any(|reply| {
            reply.contains("reasoning_effort") && reply.contains("\"value\":\"turbo\"")
        }),
        "the stand-in never received turbo as a config option: {:?}",
        fx.replies()
    );
    // No stored levels: the manifest's list decides, and the turn runs.
    let plain = spawn_ok(&fx, "plain", &runtime, "m-b", Some("high"));
    turn_ok(&fx, &agent_of(&plain), &run_of(&plain), &[]);
    assert!(
        fx.replies().iter().any(|reply| {
            reply.contains("reasoning_effort") && reply.contains("\"value\":\"high\"")
        }),
        "manifest level high never reached the stand-in: {:?}",
        fx.replies()
    );
    // set-model to another probed level, then continue.
    fx.run(&["agent", "set-model", &agent, "--effort", "medium"]);
    let next = ask_ok(&fx, &agent, &task);
    turn_ok(&fx, &agent, next["runId"].as_str().unwrap(), &[]);
    assert!(
        fx.replies().iter().any(|reply| {
            reply.contains("reasoning_effort") && reply.contains("\"value\":\"medium\"")
        }),
        "the stand-in never received medium: {:?}",
        fx.replies()
    );
    let again = ask_ok(&fx, &agent, &task);
    turn_ok(
        &fx,
        &agent,
        again["runId"].as_str().unwrap(),
        &["--context", "continue"],
    );
    assert!(
        fx.trace(&runtime).contains("session/load"),
        "no resume: {}",
        fx.trace(&runtime)
    );
    // A level in no live list is refused at spawn AND at the turn with
    // the same sentence.
    let spawn_args = spawn("other", &runtime, "m-a", Some("ultra"));
    let refs: Vec<&str> = spawn_args.iter().map(String::as_str).collect();
    let at_spawn = fx.refuse(&refs);
    assert!(at_spawn.contains("effort_not_supported"), "{at_spawn}");
    assert!(
        at_spawn.contains("Unsupported runtime effort"),
        "{at_spawn}"
    );
    let other = ask_ok(&fx, &agent, &task);
    let mut run_args = turn(&agent, other["runId"].as_str().unwrap());
    run_args.extend(["--effort".to_owned(), "ultra".to_owned()]);
    let refs: Vec<&str> = run_args.iter().map(String::as_str).collect();
    let at_turn = fx.refuse(&refs);
    assert!(at_turn.contains("effort_not_supported"), "{at_turn}");
    assert!(at_turn.contains("Unsupported runtime effort"), "{at_turn}");
}

#[test]
fn real_iso_live_effort_r9_models_apply_none_spawn_refuses_alike() {
    let fx = fixture(
        "r9none",
        serde_json::json!({"kind": "set_config_option", "key": "model"}),
        serde_json::json!({"apply": {"kind": "none", "key": Value::Null}, "levels": []}),
        &["turbo"],
        &[],
    );
    let runtime = "unverified.r9none";
    // A community runtime with `apply: none` shows no levels, whatever
    // a stale stored list says.
    let listed = fx.run(&["models", "list"]);
    let row = listed["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["model"] == "m-a")
        .unwrap();
    assert_eq!(row["efforts"], serde_json::json!([]));
    // The stale level is refused at spawn and at the turn with the same
    // sentence; the refused turn starts no child.
    let spawn_args = spawn("other", runtime, "m-a", Some("turbo"));
    let refs: Vec<&str> = spawn_args.iter().map(String::as_str).collect();
    let at_spawn = fx.refuse(&refs);
    assert!(at_spawn.contains("effort_not_supported"), "{at_spawn}");
    assert!(
        at_spawn.contains("Unsupported runtime effort"),
        "{at_spawn}"
    );
    let bare = spawn_ok(&fx, "bare", runtime, "m-a", None);
    let before = fx.trace(runtime);
    let mut run_args = turn(&agent_of(&bare), &run_of(&bare));
    run_args.extend(["--effort".to_owned(), "turbo".to_owned()]);
    let refs: Vec<&str> = run_args.iter().map(String::as_str).collect();
    let at_turn = fx.refuse(&refs);
    assert!(at_turn.contains("effort_not_supported"), "{at_turn}");
    assert!(at_turn.contains("Unsupported runtime effort"), "{at_turn}");
    assert_eq!(
        fx.trace(runtime),
        before,
        "the refused turn started a child"
    );
}
