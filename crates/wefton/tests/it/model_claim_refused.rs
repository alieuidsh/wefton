//! A bare `model:` claim holds no lease, so every leadership gate refuses
//! it: one table through the installed program. Each row runs as the model
//! against both projects (the other project's lease is live throughout, and
//! authorizes nothing here) and from inside a sandbox. Rows with a
//! person-green check prove the line itself is valid.
//!
//! Usage sources have no command surface (`usage pool-sources` is not
//! supported in this release); that gate is covered through the public API by
//! `u_guse_actor_gates::guse_blank_human_refused`.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Output;
use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;

const P1: &str = "project_1e23456789abcdef0123456789abcdef";
const P2: &str = "project_1e23456789abcdef0123456789abcde0";
const LEAD: &str = "agent_1e33456789abcdef0123456789abcdef";
const WORK: &str = "agent_1e43456789abcdef0123456789abcdef";
const SM: &str = "agent_1e93456789abcdef0123456789abcdef";
const R1: &str = "agent_1ea3456789abcdef0123456789abcdef";
const R2: &str = "agent_1eb3456789abcdef0123456789abcdef";
const R3: &str = "agent_1ec3456789abcdef0123456789abcdef";
const LEAD2: &str = "agent_1e83456789abcdef0123456789abcdef";
const REV: &str = "agent_1e53456789abcdef0123456789abcdef";
const REV2: &str = "agent_1e63b456789abcdef0123456789abcdef";

const MODEL: &str = "model:atlas";
const PERSON: &str = "human:op";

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
        (P1, SM, "worker"),
        (P1, R1, "worker"),
        (P1, R2, "worker"),
        (P1, R3, "worker"),
        (P1, REV, "reviewer"),
        (P2, LEAD2, "leader"),
        (P2, REV2, "reviewer"),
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
    // REPORTED tasks so `review assign` reaches the sender gate.
    for (project, task, assignee) in [(P1, "task-1", WORK), (P2, "task-2", LEAD2)] {
        let store = state.project_store(project).unwrap();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: task.into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(project)),
                        ("state".into(), text("REPORTED")),
                        ("assignee".into(), text(assignee)),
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
    // Both leases live: the other project's lease authorizes nothing here.
    let leases =
        wefton_agents::lease_store::lease_store(state.clone(), Duration::from_secs(3600)).unwrap();
    let now = SystemTime::now();
    for (project, holder) in [(P1, LEAD), (P2, LEAD2)] {
        wefton_agents::lease_store::acquire_lease(
            &leases,
            project,
            holder,
            PERSON,
            Duration::from_secs(3600),
            now,
        )
        .unwrap();
    }
    let data = harness.data_dir().to_path_buf();
    let root = data.clone();
    Fixture {
        harness,
        root,
        data,
    }
}

fn run(fx: &Fixture, actor: &str, sandbox: bool, argv: &[&str]) -> Output {
    let mut command = crate::harness::mcp_cmd::isolated_command(&fx.root, &fx.data);
    for key in ["WEFTON_AGENT_ID", "WEFTON_AGENT", "WEFTON_PRINCIPAL"] {
        command.env_remove(key);
    }
    if sandbox {
        command.env("WEFTON_SANDBOX", "1");
    }
    let mut full: Vec<&str> = argv.to_vec();
    full.extend(["--actor", actor]);
    command.args(&full);
    // Bounded: a gate that stopped refusing must fail here, never hang the suite.
    crate::harness::ext::run_command_timeout_without_pins(&mut command, Duration::from_secs(60))
        .expect("refusal answers within the bound")
}

fn text_of(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn expect_ok(fx: &Fixture, argv: &[&str], what: &str) -> String {
    let output = run(fx, PERSON, false, argv);
    let text = text_of(&output);
    assert!(output.status.success(), "{what} person-green: {text}");
    text
}

fn expect_refused(fx: &Fixture, project: &str, sandbox: bool, argv: &[&str], what: &str) -> String {
    let output = run(fx, MODEL, sandbox, argv);
    let text = text_of(&output);
    assert!(
        !output.status.success(),
        "{what} [{project}{}]: a bare model claim passed: {text}",
        if sandbox { ", sandbox" } else { "" },
    );
    text
}

/// One row per gate: argv per project (targets differ), an optional
/// person-green line, and an optional refusal marker proving the gate
/// (not input validation) fired.
struct Row {
    name: &'static str,
    p1: &'static [&'static str],
    p2: &'static [&'static str],
    person_green: Option<&'static [&'static str]>,
    marker: Option<&'static str>,
}

const ROWS: &[Row] = &[
    Row {
        name: "set-model",
        p1: &["agent", "set-model", SM, "--route-default", "--project", P1],
        p2: &[
            "agent",
            "set-model",
            LEAD2,
            "--route-default",
            "--project",
            P2,
        ],
        person_green: Some(&["agent", "set-model", SM, "--route-default", "--project", P1]),
        marker: Some("leader_required"),
    },
    Row {
        name: "retire",
        p1: &["agent", "retire", R3, "--project", P1],
        p2: &["agent", "retire", LEAD2, "--project", P2],
        person_green: Some(&["agent", "retire", R2, "--project", P1]),
        marker: Some("leader_required"),
    },
    Row {
        name: "resume",
        p1: &["agent", "resume", R3, "--project", P1],
        p2: &["agent", "resume", LEAD2, "--project", P2],
        person_green: None,
        marker: Some("leader_required"),
    },
    Row {
        name: "force release",
        p1: &["leader", "release", "--force", "--project", P1],
        p2: &["leader", "release", "--force", "--project", P2],
        person_green: Some(&["leader", "release", "--force", "--project", P1]),
        marker: None,
    },
    Row {
        name: "transfer",
        p1: &["leader", "transfer", "--to", R1, "--project", P1],
        p2: &["leader", "transfer", "--to", LEAD2, "--project", P2],
        person_green: None,
        marker: None,
    },
    Row {
        name: "force transfer",
        p1: &["leader", "transfer", "--to", R1, "--force", "--project", P1],
        p2: &[
            "leader",
            "transfer",
            "--to",
            LEAD2,
            "--force",
            "--project",
            P2,
        ],
        person_green: Some(&["leader", "transfer", "--to", R1, "--force", "--project", P1]),
        marker: None,
    },
    Row {
        name: "project limits",
        p1: &[
            "project",
            "limits",
            "set",
            "runner.memory_floor_mb=1140",
            "--project",
            P1,
        ],
        p2: &[
            "project",
            "limits",
            "set",
            "runner.memory_floor_mb=1140",
            "--project",
            P2,
        ],
        person_green: Some(&[
            "project",
            "limits",
            "set",
            "runner.memory_floor_mb=1140",
            "--project",
            P1,
        ]),
        marker: Some("leader_required"),
    },
    Row {
        name: "runtime hold",
        p1: &[
            "runtime-hold",
            "clear",
            "--pool",
            "openai.codex",
            "--project",
            P1,
        ],
        p2: &[
            "runtime-hold",
            "clear",
            "--pool",
            "openai.codex",
            "--project",
            P2,
        ],
        person_green: Some(&[
            "runtime-hold",
            "clear",
            "--pool",
            "openai.codex",
            "--project",
            P1,
        ]),
        marker: Some("leader_required"),
    },
    Row {
        name: "review assign",
        p1: &[
            "review",
            "assign",
            "--task",
            "task-1",
            "--reviewer",
            REV,
            "--project",
            P1,
        ],
        p2: &[
            "review",
            "assign",
            "--task",
            "task-2",
            "--reviewer",
            REV2,
            "--project",
            P2,
        ],
        person_green: None,
        marker: Some("not_project_leader"),
    },
    Row {
        name: "session run",
        p1: &["session", "run", "--agent", WORK, "--project", P1],
        p2: &["session", "run", "--agent", LEAD2, "--project", P2],
        person_green: None,
        marker: Some("--actor must be human:<name> or agent:<id>"),
    },
    Row {
        name: "session stop",
        p1: &["session", "stop", "--agent", WORK, "--project", P1],
        p2: &["session", "stop", "--agent", LEAD2, "--project", P2],
        person_green: None,
        marker: Some("--actor must be human:<name> or agent:<id>"),
    },
];

/// One global row: name, argv, sandbox argv (if it differs), failure marker.
type GlobalRow<'a> = (
    &'a str,
    &'a [&'a str],
    Option<&'a [&'a str]>,
    Option<&'a str>,
);

/// Global rows (no project): red-list add, runtime-hold clear, setup
/// (effect activation runs inside setup's sandbox init).
const GLOBAL_ROWS: &[GlobalRow<'_>] = &[
    (
        "red-list add",
        &["red-list", "add", "/tmp/nowhere-entry"],
        Some(&["red-list", "add", "/tmp/nowhere-entry"]),
        None,
    ),
    (
        "runtime-hold clear",
        &["runtime-hold", "clear", "--pool", "openai.codex"],
        Some(&["runtime-hold", "clear", "--pool", "openai.codex"]),
        Some("leader_required"),
    ),
    ("effect activation", &["setup"], None, Some("must be human")),
];

#[test]
fn model_claim_refused_at_every_leadership_gate() {
    // Only the successful commands mutate the fixtures. Keep those
    // separate. Each refusal still starts a fresh installed program.
    let refused = fixture();
    for row in ROWS {
        if let Some(green) = row.person_green {
            let fx = fixture();
            expect_ok(&fx, green, row.name);
        }
        for (project, argv) in [(P1, row.p1), (P2, row.p2)] {
            for sandbox in [false, true] {
                let text = expect_refused(&refused, project, sandbox, argv, row.name);
                if !sandbox && let Some(marker) = row.marker {
                    assert!(
                        text.contains(marker),
                        "{} [{project}]: refusal names no gate: {text}",
                        row.name
                    );
                }
            }
        }
    }
    // The refused retire wrote nothing.
    expect_refused(&refused, P1, false, ROWS[1].p1, "retire");
    let state = refused.harness.state_inputs().state.clone();
    let stored = state
        .project_store(P1)
        .unwrap()
        .get("agents", R3)
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.fields.get("status"),
        Some(&text("IDLE")),
        "refused retire wrote"
    );
}

#[test]
fn model_claim_refused_at_global_gates() {
    for &(name, argv, green, marker) in GLOBAL_ROWS {
        // Person-green runs on a throwaway fixture, then each refusal on
        // a fresh one. `setup` has no person-green: the first-run flow.
        if let Some(green) = green {
            let fx = fixture();
            expect_ok(&fx, green, name);
        }
        for sandbox in [false, true] {
            if name == "effect activation" {
                // Activation runs against a fresh data dir: setup on the
                // fixture would take the already-set-up path. The data dir
                // is a folder of its own, outside the fake home.
                let tmp = tempfile::tempdir().unwrap();
                let data = tmp.path().join("data");
                std::fs::create_dir(&data).unwrap();
                let mut command = crate::harness::mcp_cmd::isolated_command(tmp.path(), &data);
                for key in ["WEFTON_AGENT_ID", "WEFTON_AGENT", "WEFTON_PRINCIPAL"] {
                    command.env_remove(key);
                }
                if sandbox {
                    command.env("WEFTON_SANDBOX", "1");
                }
                let output = command.args(["setup", "--actor", MODEL]).output().unwrap();
                let text = text_of(&output);
                assert!(
                    !output.status.success(),
                    "{name}[{}]: a bare model claim passed: {text}",
                    if sandbox { "sandbox" } else { "host" },
                );
                if !sandbox {
                    assert!(
                        text.contains("only a person on the host can run one-command setup"),
                        "{name}: refusal names no gate: {text}"
                    );
                }
                continue;
            }
            let fx = fixture();
            let output = run(&fx, MODEL, sandbox, argv);
            let text = text_of(&output);
            assert!(
                !output.status.success(),
                "{name}[{}]: a bare model claim passed: {text}",
                if sandbox { "sandbox" } else { "host" },
            );
            if !sandbox && let Some(marker) = marker {
                assert!(
                    text.contains(marker),
                    "{name}: refusal names no gate: {text}"
                );
            }
        }
    }
}
