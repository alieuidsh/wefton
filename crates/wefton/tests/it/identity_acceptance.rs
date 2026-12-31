#![cfg(unix)]
//! A process bound to an agent can only act as that agent, through every
//! door of the installed program.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_7e23456789abcdef0123456789abcdef";
const LEAD: &str = "agent_7e33456789abcdef0123456789abcdef";
const OTHER: &str = "agent_7e43456789abcdef0123456789abcdef";

struct Fixture {
    harness: crate::harness::Prod,
    data: PathBuf,
}

fn fixture() -> Fixture {
    let harness = crate::harness::Prod::new();
    harness.seed_project(PROJECT);
    let store = harness.state_inputs().state.project_store(PROJECT).unwrap();
    let text = |value: &str| JsonValue::String(value.to_owned());
    for (id, role) in [(LEAD, "leader"), (OTHER, "worker")] {
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: BTreeMap::from([
                        ("role".into(), text(role)),
                        ("projectId".into(), text(PROJECT)),
                        ("status".into(), text("IDLE")),
                        ("name".into(), text(role)),
                    ]),
                },
            )
            .unwrap();
    }
    let data = harness.data_dir().to_path_buf();
    Fixture { harness, data }
}

fn command(data: &Path, binding: &[(&str, &str)], words: &[&str]) -> Command {
    let mut command = crate::harness::mcp_cmd::isolated_command(data, data);
    for key in ["WEFTON_AGENT_ID", "WEFTON_AGENT", "WEFTON_PRINCIPAL"] {
        command.env_remove(key);
    }
    command.envs(binding.iter().copied()).args(words);
    command
}

fn run(fx: &Fixture, binding: &[(&str, &str)], words: &[&str]) -> Output {
    command(&fx.data, binding, words).output().unwrap()
}

fn text_of(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Every file of the data folder with its content.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                files.insert(path, bytes);
            }
        }
    }
    files
}

#[test]
fn no_command_lets_a_bound_agent_name_someone_else() {
    let fx = fixture();
    let before = snapshot(&fx.data);
    let bound = [("WEFTON_AGENT_ID", OTHER)];
    let lead = format!("agent:{LEAD}");
    let mut routes: Vec<&str> = wefton_feature_ports::commands::catalog::GROUPS
        .iter()
        .copied()
        .flat_map(|group| group.routes)
        .map(|route| route.route)
        .collect();
    routes.sort_unstable();
    assert!(routes.contains(&"review record") && routes.contains(&"leader release"));
    assert!(
        routes.iter().any(|route| route.starts_with("backup ")) && routes.contains(&"batch"),
        "backup/batch routes must be walked too"
    );
    let mut through = Vec::new();
    for route in routes {
        let words: Vec<&str> = route.split(' ').collect();
        // These two only report on the program and the host.
        if matches!(words[0], "version" | "doctor") {
            continue;
        }
        let mut claim = words.clone();
        claim.extend(["--actor", &lead]);
        let output = run(&fx, &bound, &claim);
        let text = text_of(&output);
        // A command this platform does not offer is refused as unknown, and
        // a command with no --actor flag (like `mcp`) refuses the unknown
        // argument: neither lets the bound agent through.
        let refused = text.contains("identity_actor_forbidden") || text.contains("unknown");
        if output.status.success() || !refused {
            through.push(format!("{route}: {text}"));
        }
    }
    assert!(through.is_empty(), "{through:#?}");
    assert_eq!(snapshot(&fx.data), before, "something was written");
}

#[test]
fn every_form_and_door_refuses_and_writes_nothing() {
    let fx = fixture();
    let before = snapshot(&fx.data);
    let bound = [("WEFTON_PRINCIPAL", "agent:someone")];
    let equals = format!("--actor=agent:{LEAD}");
    let release = ["leader", "release", "--project", PROJECT];
    let words = [&release[..], &[equals.as_str()][..]].concat();
    let output = run(&fx, &bound, &words);
    assert!(
        text_of(&output).contains("identity_actor_forbidden"),
        "{}",
        text_of(&output)
    );
    // A repeated option on a person-only door: refused either by the
    // parser ("takes one value") or by the identity check first, but
    // refused, and nothing written either way.
    let words = [
        &release[..],
        &["--actor", "agent:someone", "--actor", "human:owner"][..],
    ]
    .concat();
    let output = run(&fx, &bound, &words);
    let text = text_of(&output);
    assert!(
        text.contains("takes one value") || text.contains("identity_actor_forbidden"),
        "{text}"
    );
    assert!(!output.status.success(), "{text}");
    // Set but empty or blank: refused, also with no --actor at all.
    for binding in [
        [("WEFTON_AGENT_ID", "")],
        [("WEFTON_AGENT", "  ")],
        [("WEFTON_PRINCIPAL", "agent:")],
    ] {
        let output = run(&fx, &binding, &release);
        assert!(
            text_of(&output).contains("identity_binding_invalid"),
            "{binding:?}: {}",
            text_of(&output)
        );
    }
    // The tool form of a command.
    let mut child = command(&fx.data, &bound, &["mcp", "--profile", "leader"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let call = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":"agent","arguments":{"args":["retire", LEAD, "--project", PROJECT, "--actor", "human:owner"]}}});
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{call}\n").as_bytes())
        .unwrap();
    let text = text_of(&child.wait_with_output().unwrap());
    assert!(text.contains("identity_actor_forbidden"), "{text}");
    // A saved context that names a person does not make the agent one.
    std::fs::write(fx.data.join("context.json"), r#"{"actor":"human:owner"}"#).unwrap();
    let shown = |binding: &[(&str, &str)]| {
        let output = run(&fx, binding, &["context", "show"]);
        assert!(output.status.success(), "{binding:?}: {}", text_of(&output));
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let report = shown(&[]);
    assert_eq!(report["actor"]["value"], "human:owner");
    assert_eq!(report["actor"]["source"], "file");
    // The bound agent never sees the saved person: the saved actor is
    // suppressed for agent identity, and dispatch acts as the bound agent.
    let report = shown(&[("WEFTON_AGENT_ID", OTHER)]);
    assert_ne!(report["actor"]["value"], "human:owner");
    assert!(
        report["actor"]["value"].is_null(),
        "bound actor must be suppressed, not the saved person: {report}"
    );
    let output = run(
        &fx,
        &[("WEFTON_AGENT_ID", OTHER)],
        &["runner", "stop", "--project", PROJECT],
    );
    assert!(!output.status.success(), "{}", text_of(&output));
    assert_eq!(
        snapshot(&fx.data)
            .keys()
            .filter(|path| !before.contains_key(*path))
            .filter(|path| path.to_string_lossy().contains("runner"))
            .count(),
        0
    );
}

#[test]
fn a_person_and_the_leader_work_as_before() {
    let fx = fixture();
    let ok = |binding: &[(&str, &str)], words: &[&str]| {
        let output = run(&fx, binding, words);
        assert!(output.status.success(), "{words:?}: {}", text_of(&output));
        text_of(&output)
    };
    let acquire = ["leader", "acquire", "--project", PROJECT, "--agent", LEAD];
    ok(
        &[],
        &[&acquire[..], &["--actor", "human:operator"]].concat(),
    );
    // The leader, bound and naming itself or nobody.
    let lead = [("WEFTON_AGENT_ID", LEAD)];
    let actor = format!("agent:{LEAD}");
    ok(
        &lead,
        &["leader", "renew", "--project", PROJECT, "--agent", LEAD],
    );
    ok(
        &lead,
        &[
            "leader",
            "renew",
            "--project",
            PROJECT,
            "--agent",
            LEAD,
            "--actor",
            &actor,
        ],
    );
    // A bound worker with no --actor is itself, not the leader or a person.
    let output = run(
        &fx,
        &[("WEFTON_AGENT_ID", OTHER)],
        &["leader", "release", "--project", PROJECT],
    );
    assert!(!output.status.success(), "{}", text_of(&output));
    let status = ok(&[], &["leader", "status", "--project", PROJECT]);
    assert!(status.contains(LEAD), "{status}");
    drop(fx.harness);
}

#[test]
fn a_refused_command_renews_no_lease() {
    let fx = fixture();
    let acquire = ["leader", "acquire", "--project", PROJECT, "--agent", LEAD];
    let output = run(
        &fx,
        &[],
        &[&acquire[..], &["--actor", "human:operator"]].concat(),
    );
    assert!(output.status.success(), "{}", text_of(&output));
    let store = fx
        .harness
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    let stale = "2020-01-01T00:00:00.000Z";
    let set_expiry = |expiry: &str| {
        let row = store.get("leases", PROJECT).unwrap().unwrap();
        let version = row.version;
        store
            .update("leases", PROJECT, Some(version), &mut |current| {
                current
                    .fields
                    .insert("expiresAt".into(), JsonValue::String(expiry.into()));
                Ok(Some(current.clone()))
            })
            .unwrap();
    };
    let expires = || match store
        .get("leases", PROJECT)
        .unwrap()
        .unwrap()
        .fields
        .get("expiresAt")
    {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("expiresAt is not text: {other:?}"),
    };
    // Even the real holder cannot renew an expired lease by reading status.
    set_expiry(stale);
    let actor = format!("agent:{LEAD}");
    let output = run(
        &fx,
        &[("WEFTON_AGENT_ID", LEAD)],
        &["leader", "status", "--project", PROJECT, "--actor", &actor],
    );
    assert!(output.status.success(), "{}", text_of(&output));
    assert_eq!(expires(), stale);
    let sentinel = "2099-01-01T00:00:00.000Z";
    set_expiry(sentinel);
    let status = ["leader", "status", "--project", PROJECT, "--actor", &actor];
    assert!(run(&fx, &[], &status).status.success());
    assert_ne!(expires(), sentinel);
    set_expiry(sentinel);
    assert!(
        !run(&fx, &[("WEFTON_AGENT_ID", OTHER)], &status)
            .status
            .success()
    );
    assert_eq!(expires(), sentinel);
    set_expiry(stale);
    let renew = [
        "leader",
        "renew",
        "--agent",
        LEAD,
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ];
    let output = run(&fx, &[("WEFTON_AGENT_ID", LEAD)], &renew);
    assert!(output.status.success(), "{}", text_of(&output));
    assert_ne!(expires(), stale);
    // A bound agent naming the holder cannot renew even explicitly.
    set_expiry(stale);
    let output = run(&fx, &[("WEFTON_AGENT_ID", OTHER)], &renew);
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("identity_actor_forbidden"), "{text}");
    assert_eq!(expires(), stale);
}

#[test]
fn a_retired_agent_cannot_take_the_lead() {
    let fx = fixture();
    let store = fx
        .harness
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    let row = store.get("agents", OTHER).unwrap().unwrap();
    store
        .update("agents", OTHER, Some(row.version), &mut |current| {
            current
                .fields
                .insert("status".into(), JsonValue::String("RETIRED".into()));
            Ok(Some(current.clone()))
        })
        .unwrap();
    for words in [
        &["leader", "acquire", "--project", PROJECT, "--agent", OTHER][..],
        &[
            "project",
            "limits",
            "set",
            "runner.paused=true",
            "--project",
            PROJECT,
        ],
    ] {
        let output = run(&fx, &[("WEFTON_AGENT_ID", OTHER)], words);
        assert!(!output.status.success(), "{words:?}: {}", text_of(&output));
    }
}

#[test]
fn agentease_released_leader_can_follow_own_acquire_command() {
    let fx = fixture();
    let store = fx
        .harness
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap();
    for id in [LEAD, OTHER] {
        store
            .update("agents", id, None, &mut |row| {
                let text = |v: &str| JsonValue::String(v.into());
                row.fields
                    .insert("runtimePluginId".into(), text("openai.codex"));
                row.fields
                    .insert("createdAt".into(), text("2026-01-01T00:00:00.000Z"));
                row.fields.insert(
                    "modelSelection".into(),
                    JsonValue::Object(
                        [
                            ("model".into(), text("explicit")),
                            ("effort".into(), text("explicit")),
                        ]
                        .into(),
                    ),
                );
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    let actor = format!("agent:{LEAD}");
    let binding = [("WEFTON_AGENT_ID", LEAD)];
    for op in ["acquire", "release"] {
        let out = run(
            &fx,
            &binding,
            &["leader", op, "--project", PROJECT, "--actor", &actor],
        );
        assert!(out.status.success(), "{}", text_of(&out));
    }
    let ask = || {
        run(
            &fx,
            &binding,
            &[
                "agent",
                "ask",
                "--agent",
                OTHER,
                "--project",
                PROJECT,
                "--actor",
                &actor,
                "--task",
                "task_123",
                "--task-text",
                "check the label",
            ],
        )
    };
    let msg = text_of(&ask());
    eprintln!("agentease lease {} bytes", msg.len());
    let acquire = format!("wefton leader acquire --project {PROJECT} --actor {actor}");
    assert!(
        msg.contains("leader_lease_not_live")
            && msg.contains(&acquire)
            && !msg.contains("Ask a person"),
        "{msg}"
    );
    let out = run(
        &fx,
        &binding,
        &acquire.split_whitespace().skip(1).collect::<Vec<_>>(),
    );
    assert!(out.status.success(), "{}", text_of(&out));
    let other = format!("agent:{OTHER}");
    store
        .update("agents", OTHER, None, &mut |row| {
            row.fields
                .insert("role".into(), JsonValue::String("leader".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = run(
        &fx,
        &binding,
        &["leader", "release", "--project", PROJECT, "--actor", &actor],
    );
    assert!(out.status.success(), "{}", text_of(&out));
    let out = run(
        &fx,
        &[("WEFTON_AGENT_ID", OTHER)],
        &["leader", "acquire", "--project", PROJECT, "--actor", &other],
    );
    assert!(out.status.success(), "{}", text_of(&out));
    let refused = text_of(&ask());
    assert!(
        refused.contains("Ask a person") && !refused.contains("wefton leader acquire"),
        "{refused}"
    );
}
