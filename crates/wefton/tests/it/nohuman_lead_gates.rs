//! The leader is the top authority; nothing waits for a person.
//! Actor matrix over the mutating commands, through the installed program:
//! leader, worker, reviewer, dispatcher, former leader, another project's
//! leader, person. The leader and the person succeed; everybody else is
//! refused with `leader_required`, naming the leader and how to ask.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Output;
use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::InsertRecord;

const P1: &str = "project_7e23456789abcdef0123456789abcdef";
const P2: &str = "project_7e23456789abcdef0123456789abcde0";
const LEAD: &str = "agent_7e33456789abcdef0123456789abcdef";
const WORK: &str = "agent_7e43456789abcdef0123456789abcdef";
const REV: &str = "agent_7e53456789abcdef0123456789abcdef";
const DISP: &str = "agent_7e63456789abcdef0123456789abcdef";
const OLD: &str = "agent_7e73456789abcdef0123456789abcdef";
const LEAD2: &str = "agent_7e83456789abcdef0123456789abcdef";
const SM: &str = "agent_7e93456789abcdef0123456789abcdef";
const R1: &str = "agent_7ea3456789abcdef0123456789abcdef";
const R2: &str = "agent_7eb3456789abcdef0123456789abcdef";
const R3: &str = "agent_7ec3456789abcdef0123456789abcdef";

struct Fixture {
    harness: crate::harness::Prod,
    root: PathBuf,
    data: PathBuf,
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

fn fixture() -> Fixture {
    let harness = crate::harness::Prod::new();
    harness.seed_project(P1);
    harness.seed_project(P2);
    let state = harness.state_inputs().state.clone();
    for (project, id, role) in [
        (P1, LEAD, "leader"),
        (P1, WORK, "worker"),
        (P1, REV, "reviewer"),
        (P1, DISP, "dispatcher"),
        (P1, OLD, "leader"),
        (P1, SM, "worker"),
        (P1, R1, "worker"),
        (P1, R2, "worker"),
        (P1, R3, "worker"),
        (P2, LEAD2, "leader"),
    ] {
        let store = state.project_store(project).unwrap();
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(project)),
                        ("role".into(), text(role)),
                        ("runtimePluginId".into(), text("runtime")),
                        ("status".into(), text("IDLE")),
                        ("name".into(), text(role)),
                        ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                        (
                            "modelSelection".into(),
                            JsonValue::Object(BTreeMap::from([
                                ("model".into(), text("cell")),
                                ("effort".into(), text("cell")),
                            ])),
                        ),
                    ]),
                },
            )
            .unwrap();
    }
    // A model catalog so `agent set-model --route-default` resolves.
    let catalog = JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
        ("model".into(), text("g6")),
        ("cli".into(), text("runtime")),
        ("cliId".into(), text("g6")),
        ("efforts".into(), JsonValue::Array(vec![text("high")])),
    ]))]);
    let assignments = JsonValue::Object(BTreeMap::from([(
        "runtime".into(),
        JsonValue::Object(BTreeMap::from([(
            "worker".into(),
            JsonValue::Object(BTreeMap::from([
                ("model".into(), text("g6")),
                ("effort".into(), text("high")),
            ])),
        )])),
    )]));
    let root_store = state.store();
    match root_store.get("model-policy", "policy").unwrap() {
        Some(_) => root_store
            .update("model-policy", "policy", None, &mut |draft| {
                draft.fields.insert("catalog".into(), catalog.clone());
                draft
                    .fields
                    .insert("assignments".into(), assignments.clone());
                Ok(None)
            })
            .unwrap(),
        None => root_store
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: BTreeMap::from([
                        ("catalog".into(), catalog),
                        ("assignments".into(), assignments),
                    ]),
                },
            )
            .unwrap(),
    };
    // OLD held P1's lease and let it expire; LEAD holds it live now.
    let leases =
        wefton_agents::lease_store::lease_store(state.clone(), Duration::from_secs(3600)).unwrap();
    let past = SystemTime::now() - Duration::from_secs(7200);
    wefton_agents::lease_store::acquire_lease(
        &leases,
        P1,
        OLD,
        "human:op",
        Duration::from_secs(3600),
        past,
    )
    .unwrap();
    let now = SystemTime::now();
    wefton_agents::lease_store::acquire_lease(
        &leases,
        P1,
        LEAD,
        "human:op",
        Duration::from_secs(3600),
        now,
    )
    .unwrap();
    wefton_agents::lease_store::acquire_lease(
        &leases,
        P2,
        LEAD2,
        "human:op",
        Duration::from_secs(3600),
        now,
    )
    .unwrap();
    let data = harness.data_dir().to_path_buf();
    let root = data.clone();
    Fixture {
        harness,
        root,
        data,
    }
}

/// Run the installed program as a bound agent (`None` actor flag: the actor
/// defaults to the bound id) or as a person (`--actor human:<name>`).
fn run(fx: &Fixture, binding: Option<&str>, argv: &[&str]) -> Output {
    let mut command = crate::harness::mcp_cmd::isolated_command(&fx.root, &fx.data);
    for key in ["WEFTON_AGENT_ID", "WEFTON_AGENT", "WEFTON_PRINCIPAL"] {
        command.env_remove(key);
    }
    let mut argv = argv.to_vec();
    match binding {
        Some(id) => {
            command.env("WEFTON_AGENT_ID", id);
        }
        None => {
            argv.push("--actor");
            argv.push("human:op");
        }
    }
    command.args(&argv).output().unwrap()
}

fn text_of(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn expect_ok(fx: &Fixture, binding: Option<&str>, argv: &[&str], what: &str) -> String {
    let output = run(fx, binding, argv);
    let text = text_of(&output);
    assert!(output.status.success(), "{what}: {text}");
    assert!(
        !text.contains("human_required"),
        "{what}: still asks for a person: {text}"
    );
    if argv.contains(&"--json") {
        return String::from_utf8(output.stdout).unwrap();
    }
    text
}

fn expect_leader_required(fx: &Fixture, binding: Option<&str>, argv: &[&str], what: &str) {
    let output = run(fx, binding, argv);
    let text = text_of(&output);
    assert!(
        !output.status.success(),
        "{what}: unexpectedly passed: {text}"
    );
    assert!(
        text.contains("leader_required"),
        "{what}: wrong reason: {text}"
    );
    assert!(
        !text.contains("human_required"),
        "{what}: still answers human_required: {text}"
    );
    assert!(
        text.contains(LEAD),
        "{what}: does not name the leader: {text}"
    );
    assert!(
        text.contains("wefton message send"),
        "{what}: does not say how to ask: {text}"
    );
}

fn audit_has(fx: &Fixture, action: &str, actor: &str) -> bool {
    let state = fx.harness.state_inputs().state.clone();
    let tail = state.audit().read_tail(50, &mut |_| {}).unwrap();
    tail.into_iter()
        .any(|event| event.action == action && event.actor == actor)
}

#[test]
fn nohuman_set_model_matrix() {
    let fx = fixture();
    let argv = ["agent", "set-model", SM, "--route-default", "--project", P1];
    // The person first: green today and after, proving the fixture.
    expect_ok(&fx, None, &argv, "person");
    expect_ok(&fx, Some(LEAD), &argv, "leader");
    for (binding, what) in [
        (Some(WORK), "worker"),
        (Some(REV), "reviewer"),
        (Some(DISP), "dispatcher"),
        (Some(OLD), "former leader"),
        (Some(LEAD2), "other project's leader"),
    ] {
        expect_leader_required(&fx, binding, &argv, what);
    }
    assert!(
        audit_has(&fx, "agent.set_model", &format!("agent:{LEAD}")),
        "leader set-model not audited with the real actor"
    );
}

#[test]
fn nohuman_retire_matrix() {
    let fx = fixture();
    // The person first: green today and after, proving the fixture.
    expect_ok(
        &fx,
        None,
        &["agent", "retire", R2, "--project", P1],
        "person",
    );
    expect_ok(
        &fx,
        Some(LEAD),
        &["agent", "retire", R1, "--project", P1],
        "leader",
    );
    let refused = ["agent", "retire", R3, "--project", P1];
    for (binding, what) in [
        (Some(WORK), "worker"),
        (Some(REV), "reviewer"),
        (Some(DISP), "dispatcher"),
        (Some(OLD), "former leader"),
        (Some(LEAD2), "other project's leader"),
    ] {
        expect_leader_required(&fx, binding, &refused, what);
    }
    assert!(
        audit_has(&fx, "agent.retire", &format!("agent:{LEAD}")),
        "leader retire not audited with the real actor"
    );
    // The refused target is untouched.
    let state = fx.harness.state_inputs().state.clone();
    let row = state
        .project_store(P1)
        .unwrap()
        .get("agents", R3)
        .unwrap()
        .unwrap();
    assert_eq!(
        row.fields.get("status"),
        Some(&text("IDLE")),
        "refused retire wrote"
    );
}

#[test]
fn nohuman_runtime_hold_clear_matrix() {
    let fx = fixture();
    // Failure holds are keyed by pool+group with no project, so a clear
    // without --project is a global act like pool sources: the person and
    // any sitting leader pass; a worker, reviewer, dispatcher, or former
    // leader is refused with leader_required. The pool names nothing
    // recorded, so the grant shows as a clean refusal-free run.
    // runtime-hold clear needs an explicit --actor; the bound id matches
    // the process binding, and run() adds human:op for the person.
    let output_for = |binding: Option<&str>| {
        let claimed = binding.map(|id| format!("agent:{id}"));
        let mut argv = vec!["runtime-hold", "clear", "--pool", "openai.codex"];
        if let Some(actor) = &claimed {
            argv.push("--actor");
            argv.push(actor.as_str());
        }
        run(&fx, binding, &argv)
    };
    // The person first: green today and after, proving the fixture.
    for (binding, what) in [
        (None, "person"),
        (Some(LEAD), "leader"),
        (Some(LEAD2), "sitting leader of another project"),
    ] {
        let output = output_for(binding);
        let text = text_of(&output);
        assert!(output.status.success(), "{what}: {text}");
        assert!(
            !text.contains("human_required"),
            "{what}: still asks for a person: {text}"
        );
    }
    // A global act names no single leader; the refusal still says how to ask.
    for (binding, what) in [
        (Some(WORK), "worker"),
        (Some(REV), "reviewer"),
        (Some(DISP), "dispatcher"),
        (Some(OLD), "former leader"),
    ] {
        let output = output_for(binding);
        let text = text_of(&output);
        assert!(
            !output.status.success(),
            "{what}: unexpectedly passed: {text}"
        );
        assert!(
            text.contains("leader_required"),
            "{what}: wrong reason: {text}"
        );
        assert!(
            !text.contains("human_required"),
            "{what}: still answers human_required: {text}"
        );
        assert!(
            text.contains("wefton message send"),
            "{what}: does not say how to ask: {text}"
        );
    }
    let mut sandboxed = crate::harness::mcp_cmd::isolated_command(&fx.root, &fx.data);
    let output = sandboxed
        .env("WEFTON_SANDBOX", "1")
        .env("WEFTON_AGENT_ID", LEAD)
        .args([
            "runtime-hold",
            "clear",
            "--pool",
            "openai.codex",
            "--actor",
            &format!("agent:{LEAD}"),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{}", text_of(&output));
    let global_duration = run(
        &fx,
        None,
        &[
            "runtime-hold",
            "clear",
            "--pool",
            "openai.codex",
            "--for",
            "2h",
        ],
    );
    assert!(
        !global_duration.status.success() && text_of(&global_duration).contains("--project"),
        "{}",
        text_of(&global_duration)
    );
    // One project's pacing is project-scoped: another project's leader is
    // refused (the pre-existing sandbox check refuses a bound process first;
    // never as a person-gate).
    let lead2 = format!("agent:{LEAD2}");
    let pacing = [
        "runtime-hold",
        "clear",
        "--pool",
        "openai.codex",
        "--project",
        P1,
        "--for",
        "6h",
        "--actor",
        lead2.as_str(),
    ];
    let output = run(&fx, Some(LEAD2), &pacing);
    let text = text_of(&output);
    assert!(
        !output.status.success(),
        "other project's leader pacing: {text}"
    );
    assert!(
        !text.contains("human_required"),
        "other project's leader pacing: {text}"
    );
}

#[test]
fn nohuman_runtime_hold_clear_global_ignores_exported_project() {
    let fx = fixture();
    // An exported WEFTON_PROJECT must not turn the global clear into a
    // project-scoped one: another project's sitting leader still passes,
    // and no pacing is lifted for the exported project.
    let run_env = |binding: Option<&str>, argv: &[&str]| {
        let mut command = crate::harness::mcp_cmd::isolated_command(&fx.root, &fx.data);
        for key in ["WEFTON_AGENT_ID", "WEFTON_AGENT", "WEFTON_PRINCIPAL"] {
            command.env_remove(key);
        }
        command.env("WEFTON_PROJECT", P1);
        let mut full: Vec<String> = argv.iter().map(|word| word.to_string()).collect();
        match binding {
            Some(id) => {
                command.env("WEFTON_AGENT_ID", id);
                full.push("--actor".into());
                full.push(format!("agent:{id}"));
            }
            None => {
                full.push("--actor".into());
                full.push("human:op".into());
            }
        }
        command.args(&full).output().unwrap()
    };
    let argv = ["runtime-hold", "clear", "--pool", "openai.codex"];
    for (binding, what) in [
        (None, "person"),
        (Some(LEAD), "leader"),
        (Some(LEAD2), "sitting leader of another project"),
    ] {
        let output = run_env(binding, &argv);
        let text = text_of(&output);
        assert!(output.status.success(), "{what}: {text}");
        assert!(
            !text.contains("pacingLiftedUntil"),
            "{what}: lifted pacing unasked: {text}"
        );
    }
}

#[test]
fn nohuman_maintenance_matrix() {
    let fx = fixture();
    let argv = ["maintenance", "--only", "prune", "--project", P1];
    // The person first: green today and after, proving the fixture.
    expect_ok(&fx, None, &argv, "person");
    expect_ok(&fx, Some(LEAD), &argv, "leader");
    for (binding, what) in [
        (Some(WORK), "worker"),
        (Some(REV), "reviewer"),
        (Some(DISP), "dispatcher"),
        (Some(OLD), "former leader"),
        (Some(LEAD2), "other project's leader"),
    ] {
        expect_leader_required(&fx, binding, &argv, what);
    }
}

#[test]
fn nohuman_limits_matrix() {
    let fx = fixture();
    let argv = [
        "project",
        "limits",
        "set",
        "runner.memory_floor_mb=1140",
        "--project",
        P1,
    ];
    // The person first: green today and after, proving the fixture.
    expect_ok(&fx, None, &argv, "person");
    expect_ok(&fx, Some(LEAD), &argv, "leader");
    for (binding, what) in [
        (Some(WORK), "worker"),
        (Some(REV), "reviewer"),
        (Some(DISP), "dispatcher"),
        (Some(OLD), "former leader"),
        (Some(LEAD2), "other project's leader"),
    ] {
        expect_leader_required(&fx, binding, &argv, what);
    }
}

#[test]
fn nohuman_session_stop_matrix() {
    let fx = fixture();
    // R1 is a worker of P1 with no running session. The service decides:
    // the leader and the person are admitted (`no_running_session`, with
    // --force-unconfirmed included); everybody else is refused with
    // `leader_required` before anything is looked at or settled. The person
    // names `--actor` explicitly; a bound caller is its binding.
    let person_argv = [
        "session",
        "stop",
        "--agent",
        R1,
        "--project",
        P1,
        "--force-unconfirmed",
        "--actor",
        "human:op",
    ];
    let bound_argv = [
        "session",
        "stop",
        "--agent",
        R1,
        "--project",
        P1,
        "--force-unconfirmed",
    ];
    let text = expect_ok(&fx, None, &person_argv, "person");
    assert!(text.contains("no_running_session"), "{text}");
    let text = expect_ok(&fx, Some(LEAD), &bound_argv, "leader");
    assert!(text.contains("no_running_session"), "{text}");
    for (binding, what) in [
        (Some(WORK), "worker"),
        (Some(REV), "reviewer"),
        (Some(DISP), "dispatcher"),
        (Some(OLD), "former leader"),
        (Some(LEAD2), "other project's leader"),
    ] {
        expect_leader_required(&fx, binding, &bound_argv, what);
        assert!(
            !audit_has(&fx, "session.stop", &format!("agent:{}", binding.unwrap())),
            "{what}: a refused stop wrote audit"
        );
    }
    // Without a stated project the scope resolves from the row, then the
    // same wall decides.
    let unstated = [
        "session",
        "stop",
        "--agent",
        R1,
        "--force-unconfirmed",
        "--actor",
        "human:op",
    ];
    let unstated_bound = ["session", "stop", "--agent", R1, "--force-unconfirmed"];
    expect_ok(&fx, None, &unstated, "person unstated");
    expect_leader_required(&fx, Some(WORK), &unstated_bound, "worker unstated");
    // A missing id answers the same refusal for a caller without the
    // right, and a lookup error for the person.
    let missing = [
        "session",
        "stop",
        "--agent",
        "agent_missing",
        "--project",
        P1,
    ];
    let missing_person = [
        "session",
        "stop",
        "--agent",
        "agent_missing",
        "--project",
        P1,
        "--actor",
        "human:op",
    ];
    expect_leader_required(&fx, Some(WORK), &missing, "worker missing");
    let output = run(&fx, None, &missing_person);
    let text = text_of(&output);
    assert!(!output.status.success(), "person missing: {text}");
    assert!(
        !text.contains("leader_required"),
        "person missing answers the lookup error: {text}"
    );
}

#[test]
fn nohuman_sandbox_person_stops_nothing() {
    // A bare `human:` claim from inside a sandbox counts for nothing: the
    // same stop the person passes outside is refused inside, before
    // anything is looked at or settled.
    let fx = fixture();
    let argv = [
        "session",
        "stop",
        "--agent",
        R1,
        "--project",
        P1,
        "--actor",
        "human:op",
    ];
    let mut sandboxed = crate::harness::mcp_cmd::isolated_command(&fx.root, &fx.data);
    for key in ["WEFTON_AGENT_ID", "WEFTON_AGENT", "WEFTON_PRINCIPAL"] {
        sandboxed.env_remove(key);
    }
    sandboxed.env("WEFTON_SANDBOX", "1");
    let output = sandboxed.args(argv).output().unwrap();
    let text = text_of(&output);
    assert!(!output.status.success(), "sandboxed person passed: {text}");
    assert!(text.contains("leader_required"), "sandboxed person: {text}");
    assert!(
        !audit_has(&fx, "session.stop", "human:op"),
        "sandboxed stop wrote audit"
    );
}

#[test]
fn setlive_lists_only_the_callers_project_for_leader_and_dispatcher() {
    let fx = fixture();
    let state = fx.harness.state_inputs().state.clone();
    let store = state.project_store(P1).unwrap();
    store
        .update("agents", R1, None, &mut |row| {
            row.fields.insert("status".into(), text("BUSY"));
            row.fields.insert(
                "currentTurn".into(),
                JsonValue::Object(BTreeMap::from([
                    ("turnId".into(), text("turn-busy")),
                    ("messageId".into(), text("message-busy")),
                ])),
            );
            Ok(None)
        })
        .unwrap();
    store
        .insert(
            "messages",
            &InsertRecord {
                id: "message-busy".into(),
                fields: BTreeMap::from([("task_id".into(), text("task-busy"))]),
            },
        )
        .unwrap();
    store
        .update("agents", R2, None, &mut |row| {
            row.fields.insert("paused".into(), JsonValue::Bool(true));
            Ok(None)
        })
        .unwrap();
    fx.harness.seed_runtime("openai.codex");
    store
        .update("agents", R3, None, &mut |row| {
            row.fields
                .insert("runtimePluginId".into(), text("openai.codex"));
            row.fields.insert("modelId".into(), text("fixture-codex"));
            row.fields.insert("effort".into(), text("medium"));
            Ok(None)
        })
        .unwrap();
    let args = ["agent", "list", "--project", P1, "--json"];
    for actor in [Some(LEAD), Some(DISP), None] {
        let output = run(&fx, actor, &args);
        assert!(output.status.success(), "{}", text_of(&output));
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["project"], P1);
        let agents = value["agents"].as_array().unwrap();
        assert!(!agents.iter().any(|seat| seat["id"] == LEAD2));
        let worker = agents.iter().find(|seat| seat["id"] == WORK).unwrap();
        assert_eq!(worker["name"], "worker");
        assert_eq!(worker["role"], "worker");
        assert_eq!(worker["runtime"], "runtime");
        assert!(worker["model"].is_null(), "{worker}");
        assert!(worker["level"].is_null(), "{worker}");
        assert_eq!(worker["busy"], false);
        assert_eq!(worker["canStart"], false);
        assert_eq!(worker["reason"], "runtime_not_ready");
        let busy = agents.iter().find(|seat| seat["id"] == R1).unwrap();
        assert_eq!(busy["busy"], true);
        assert_eq!(busy["canStart"], false);
        assert_eq!(busy["reason"], "agent_busy");
        assert_eq!(busy["task"], "task-busy");
        assert_eq!(busy["turn"], "turn-busy");
        let paused = agents.iter().find(|seat| seat["id"] == R2).unwrap();
        assert_eq!(paused["reason"], "agent_paused");
        let ready = agents.iter().find(|seat| seat["id"] == R3).unwrap();
        assert_eq!(ready["canStart"], true, "{ready}");
        assert_eq!(ready["level"], "medium");
        assert!(ready["reason"].is_null(), "{ready}");
    }
    for (locale, paused) in [("en", "The seat is paused"), ("zh-TW", "席位已暫停")] {
        let mut command = crate::harness::mcp_cmd::isolated_command(&fx.root, &fx.data);
        command
            .env("WEFTON_PROJECT_ID", P1)
            .env("WEFTON_LANG", locale)
            .args(["agent", "list"]);
        let output =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(30))
                .unwrap();
        assert!(output.status.success(), "{}", text_of(&output));
        let text = text_of(&output);
        assert!(text.contains("busy task=task-busy"), "{text}");
        assert!(
            text.lines()
                .any(|line| line.contains(R2) && line.contains(paused)),
            "{text}"
        );
    }
    for actor in [WORK, REV, OLD, LEAD2] {
        assert!(!run(&fx, Some(actor), &args).status.success(), "{actor}");
    }
}

#[test]
fn setlive_removed_setting_is_refused_by_settings_set() {
    let fx = fixture();
    let result = run(
        &fx,
        None,
        &[
            "settings",
            "set",
            "runtime_rpm",
            r#"{"claude.cli":5}"#,
            "--project",
            P1,
        ],
    );
    assert!(!result.status.success(), "{}", text_of(&result));
    assert!(
        text_of(&result).contains("runtime_rpm"),
        "{}",
        text_of(&result)
    );
}

#[test]
fn setlive_project_limits_set_refuses_retired_runner_setting() {
    let fx = fixture();
    expect_ok(
        &fx,
        Some(LEAD),
        &[
            "project",
            "limits",
            "set",
            "runner.maxConsecutiveFailures=null",
            "--project",
            P1,
        ],
        "remove a retired setting",
    );
    for patch in [
        "runner.maxConsecutiveFailures=4",
        r#"runner={"maxConsecutiveFailures":4}"#,
    ] {
        let output = run(
            &fx,
            Some(LEAD),
            &["project", "limits", "set", patch, "--project", P1],
        );
        assert!(!output.status.success(), "{}", text_of(&output));
        assert!(text_of(&output).contains("runner.maxConsecutiveFailures is retired"));
    }
}

#[test]
fn setlive_runner_once_honors_message_failure_limit_on_restart() {
    // The restart needs one paused addressee, not the two-project
    // authority matrix. Keep all three runner processes independent.
    let harness = crate::harness::Prod::new();
    harness.seed_session_host(P1, LEAD, WORK);
    let data = harness.data_dir().to_path_buf();
    let fx = Fixture {
        harness,
        root: data.clone(),
        data,
    };
    let state = fx.harness.state_inputs().state.clone();
    let store = state.project_store(P1).unwrap();
    store
        .update("agents", WORK, None, &mut |row| {
            row.fields.insert("paused".into(), JsonValue::Bool(true));
            Ok(None)
        })
        .unwrap();
    let queued = expect_ok(
        &fx,
        None,
        &[
            "message",
            "send",
            WORK,
            "try once",
            "--project",
            P1,
            "--json",
        ],
        "queue a message",
    );
    let queued: serde_json::Value = serde_json::from_str(queued.trim()).unwrap();
    let id = queued["messageId"].as_str().unwrap();
    // The previous runner recorded a failed turn and exited before settlement.
    store
        .insert(
            "runner-wake-failures",
            &InsertRecord {
                id: id.into(),
                fields: BTreeMap::from([
                    ("project_id".into(), text(P1)),
                    ("count".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                ]),
            },
        )
        .unwrap();
    let delivery = || store.get("messages", id).unwrap().unwrap().fields["delivery_state"].clone();
    let once = ["runner", "run", "--once", "--project", P1];
    expect_ok(&fx, None, &once, "run with the default failure limit");
    assert_eq!(delivery(), text("QUEUED"));
    expect_ok(
        &fx,
        None,
        &[
            "settings",
            "set",
            "runner.maxMessageFailures",
            "1",
            "--project",
            P1,
        ],
        "lower the failure limit",
    );
    expect_ok(&fx, None, &once, "settle a message at the configured limit");
    assert_eq!(delivery(), text("FAILED"));
    expect_ok(&fx, None, &once, "restart after settlement");
    assert!(store.get("runner-wake-failures", id).unwrap().is_none());
}

#[test]
fn setlive_doctor_names_ignored_settings_once() {
    let fx = fixture();
    let state = fx.harness.state_inputs().state.clone();
    let stored = wefton_storage::st_state_files::parse_json_text(
        r#"{"limits":{"runtime_rpm":{"claude.cli":9},"runner":{"maxConsecutiveFailures":17,"maxConcurrent":23}}}"#,
    )
    .unwrap();
    for project in [P1, P2] {
        state
            .store()
            .update("projects", project, None, &mut |row| {
                row.fields.insert("policy".into(), stored.clone());
                Ok(None)
            })
            .unwrap();
    }
    let doctor = crate::harness::mcp_cmd::isolated_command(&fx.root, &fx.data)
        .env("WEFTON_DOCTOR_DNS_HOST", "localhost")
        .args(["doctor", "--no-canary", "--json"])
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", text_of(&doctor)));
    let counts = report["runnerConcurrency"].as_str().unwrap();
    assert!(counts.contains("[machine]"));
    for project in [P1, P2] {
        assert!(
            counts.contains(&format!("{project} = 23 [project]")),
            "{counts}"
        );
    }
    let notice = report["ignoredSettings"]
        .as_str()
        .expect("one diagnostic has the removed keys");
    for key in ["runner.maxConsecutiveFailures", "runtime_rpm"] {
        assert!(notice.contains(key), "{notice}");
    }
    // Each language lists each key once, including when multiple projects contain it.
    assert_eq!(notice.matches("runtime_rpm").count(), 2, "{notice}");
    assert!(!notice.contains("claude.cli"), "{notice}");

    let settings = expect_ok(
        &fx,
        Some(LEAD),
        &["settings", "show", "--project", P1, "--json"],
        "list active settings",
    );
    assert!(!settings.contains("runtime_rpm"), "{settings}");
}

#[test]
fn diskfull_extra_spend_refuses_the_entire_patch_over_batch_and_mcp() {
    use std::io::{Seek, Write};
    let fx = fixture();
    let state = fx.harness.state_inputs().state.clone();
    let row = || state.store().get("projects", P1).unwrap().unwrap();
    let before = row();
    let args = [
        "project",
        "limits",
        "set",
        "heartbeat_s=49",
        r#"usage={"extra_spend_cents":250}"#,
        "--project",
        P1,
    ];
    let reason = "usage_extra_spend_human_required";
    std::fs::write(
        fx.root.join("ops"),
        serde_json::json!({"cmd": args}).to_string(),
    )
    .unwrap();
    let batch = run(&fx, Some(LEAD), &["batch", "--file", "ops", "--json"]);
    assert!(!batch.status.success(), "{batch:?}");
    let report: serde_json::Value = serde_json::from_slice(&batch.stdout).unwrap();
    assert_eq!(report["results"][0]["reason"], reason, "{batch:?}");
    assert_eq!(row(), before);

    let call = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "project", "arguments": {"args": &args[1..]}}
    });
    let mut request = tempfile::tempfile().unwrap();
    writeln!(request, "{call}").unwrap();
    request.rewind().unwrap();
    let reply = tempfile::tempfile().unwrap();
    let child = crate::harness::mcp_cmd::isolated_command(&fx.root, &fx.data)
        .env("WEFTON_AGENT_ID", LEAD)
        .arg("mcp")
        .stdin(request)
        .stdout(reply.try_clone().unwrap())
        .spawn()
        .unwrap();
    let (status, timed_out) = crate::harness::ext::wait_for_command(child, Duration::from_secs(60));
    assert!(status.success() && !timed_out);
    let bytes = crate::harness::ext::command_output(reply, 64 * 1024);
    let frame: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(frame["result"]["isError"], true, "{frame}");
    assert!(frame.to_string().contains(reason), "{frame}");
    assert_eq!(row(), before);
    assert!(!audit_has(
        &fx,
        "policy.limits_set",
        &format!("agent:{LEAD}")
    ));
}

#[test]
fn quotahold2_only_a_person_can_set_the_extra_plan_ceiling() {
    let fx = fixture();
    let set = [
        "project",
        "limits",
        "set",
        "usage.extra_spend_cents=250",
        "--project",
        P1,
    ];
    let denied = run(&fx, Some(LEAD), &set);
    assert!(!denied.status.success(), "{}", text_of(&denied));
    assert!(
        text_of(&denied).contains("usage_extra_spend_human_required"),
        "{}",
        text_of(&denied)
    );
    expect_ok(&fx, None, &set, "set the paid ceiling as a person");
    let settings = [
        "settings",
        "set",
        "usage.extra_spend_cents",
        "300",
        "--project",
        P1,
    ];
    let denied = run(&fx, Some(LEAD), &settings);
    assert!(text_of(&denied).contains("usage_extra_spend_human_required"));
    expect_ok(
        &fx,
        None,
        &settings,
        "set the same ceiling through settings",
    );
    let shown = expect_ok(
        &fx,
        Some(LEAD),
        &["settings", "show", "--project", P1, "--json"],
        "show the ceiling and who can change it",
    );
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    let row = shown["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == "usage.extra_spend_cents")
        .unwrap();
    assert_eq!(row["value"], "300");
    assert_eq!(row["changedBy"], "person only");
}

#[test]
fn setlive_display_zone_refuses_unusable_values() {
    let fx = fixture();
    let args = [
        "settings",
        "set",
        "usage.display_zone",
        "Asia/Taipei",
        "--project",
        P1,
    ];
    let refused = run(&fx, Some(LEAD), &args);
    assert!(!refused.status.success(), "{}", text_of(&refused));
    assert!(
        text_of(&refused).contains("fixed offset"),
        "{}",
        text_of(&refused)
    );
    let args = [
        "settings",
        "set",
        "usage.display_zone",
        "+08:00",
        "--project",
        P1,
    ];
    expect_ok(&fx, Some(LEAD), &args, "fixed offset");
}
