//! ACCEPTANCE:
//! CLI and ACP integration tests cover each
//! case through the real command. (The version-takeover seat
//! migration lives with the ACP rigs it needs, and the Copilot fetch
//! fixture test named SHARED runs as its own file.)
#![cfg(target_os = "linux")]

use crate::harness::Prod;

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

fn text(value: &str) -> wefton_foundation::core_error::JsonValue {
    wefton_foundation::core_error::JsonValue::String(value.into())
}

/// READY codex plus a two-row catalog, newest row first: the only
/// launch input the one start function reads for the seat model.
fn newest_first_project(prod: &Prod) {
    use wefton_state_ports::store::InsertRecord;
    let dir = prod.data_dir();
    let binary = dir.join("stub-codex");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.163.0; fi\n",
        0o755,
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("runtimes")).unwrap();
    // A repo folder for the second seat's worktree to come from.
    std::fs::create_dir_all(dir.join("repo")).unwrap();
    std::fs::write(
        dir.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"openai.codex","state":"READY","path":"{}","plugin_version":"0.163.0"}}]}}"#,
            binary.display()
        ),
    )
    .unwrap();
    let row = |model: &str, cli_id: &str| {
        wefton_foundation::core_error::JsonValue::Object(
            [
                ("model".into(), text(model)),
                ("cli".into(), text("openai.codex")),
                ("cliId".into(), text(cli_id)),
                (
                    "efforts".into(),
                    wefton_foundation::core_error::JsonValue::Array(vec![text("high")]),
                ),
            ]
            .into(),
        )
    };
    let store = prod.state_inputs().state.store();
    store
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [(
                    "catalog".into(),
                    wefton_foundation::core_error::JsonValue::Array(
                        [row("new-model", "new-model"), row("old-model", "old-model")].into(),
                    ),
                )]
                .into(),
            },
        )
        .unwrap();
    // A project with a current launch policy, so the spawns below
    // succeed instead of stopping at the policy gate.
    store
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("name".into(), text("harness-r6-join")),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                    (
                        "policyRevision".into(),
                        wefton_foundation::core_error::JsonValue::Number(
                            wefton_foundation::core_error::JsonNumber::Unsigned(1),
                        ),
                    ),
                    (
                        "policy".into(),
                        wefton_foundation::core_error::JsonValue::Object(
                            [(
                                "limits".into(),
                                wefton_foundation::core_error::JsonValue::Object(
                                    [(
                                        "runner".into(),
                                        wefton_foundation::core_error::JsonValue::Object(
                                            [(
                                                "auto_start".into(),
                                                wefton_foundation::core_error::JsonValue::Bool(
                                                    false,
                                                ),
                                            )]
                                            .into(),
                                        ),
                                    )]
                                    .into(),
                                ),
                            )]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
}

/// The first `agent_…` token of the command's output.
fn spawned_id(out: &crate::harness::ext::CliOutput) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|token| token.starts_with("agent_"))
        .unwrap_or_else(|| panic!("no agent id in: {stdout}"))
        .to_owned()
}

/// A reviewer starts with the model selected by its admission policy,
/// while recording that no model was requested explicitly.
#[test]
fn r6_join_unnamed_reviewer_stores_admitted_model() {
    let prod = Prod::new();
    newest_first_project(&prod);
    let lead = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "lead",
        "--role",
        "leader",
        "--runtime",
        "openai.codex",
        "--model",
        "new-model",
        "--task-title",
        "lead",
    ]);
    assert!(lead.status.success(), "{}", lead.stderr_str());
    let _lead_id = spawned_id(&lead);
    // Without a role assignment, the first catalog row must not pin the seat.
    let unassigned = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "reviewer-unassigned",
        "--role",
        "reviewer",
        "--runtime",
        "openai.codex",
        "--seat",
    ]);
    assert!(unassigned.status.success(), "{}", unassigned.stderr_str());
    assert_eq!(
        seat_model_opt(prod.data_dir(), &spawned_id(&unassigned)),
        None
    );
    // A real reviewer role assignment is selected and recorded at admission.
    use wefton_foundation::core_error::JsonValue;
    prod.state_inputs()
        .state
        .store()
        .update("model-policy", "policy", None, &mut |row| {
            row.fields.insert(
                "assignments".into(),
                JsonValue::Object(
                    [(
                        "openai.codex".into(),
                        JsonValue::Object(
                            [(
                                "reviewer".into(),
                                JsonValue::Object([("model".into(), text("new-model"))].into()),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    // A review seat needs no sender and no worktree.
    let out = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "reviewer",
        "--role",
        "reviewer",
        "--runtime",
        "openai.codex",
        "--seat",
    ]);
    let stderr = out.stderr_str();
    assert!(out.status.success(), "{stderr}");
    let reviewer = spawned_id(&out);
    assert_eq!(
        seat_model_opt(prod.data_dir(), &reviewer).as_deref(),
        Some("new-model")
    );
    let stdout: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(stdout["model"], "new-model");
    assert_eq!(stdout["source"]["model"], "policy");
}

/// The model of a seat, from the project-scoped store the spawn wrote.
fn seat_model_opt(data_dir: &std::path::Path, agent: &str) -> Option<String> {
    use wefton_state_ports::store::StorePort as _;
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};
    let store = open_file_store(FileStoreOptions {
        dir: data_dir.join("projects").join(PROJECT),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 0,
    });
    let seat = store.get("agents", agent).unwrap().unwrap();
    match seat.fields.get("modelId") {
        Some(wefton_foundation::core_error::JsonValue::String(model)) => Some(model.clone()),
        None | Some(wefton_foundation::core_error::JsonValue::Null) => None,
        other => panic!("invalid stored seat model: {other:?}"),
    }
}

/// An unsigned Copilot stand-in: it answers `--version` but matches
/// no signed list, so admission can only confirm it, never verify it.
fn unsigned_copilot(dir: &std::path::Path) -> std::path::PathBuf {
    let binary = dir.join("copilot-unsigned");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh\necho 'GitHub Copilot CLI 1.0.0.'\n",
        0o755,
    )
    .unwrap();
    binary
}

fn installed_setup(
    data_dir: &std::path::Path,
    binary: &std::path::Path,
    actor: &str,
) -> std::process::Output {
    let home = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home.path())
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env(
            "WEFTON_CANARY_CONNECT",
            listener.local_addr().unwrap().to_string(),
        )
        .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
        .args([
            "setup",
            "--defaults",
            "--no-project",
            "--machine",
            "--confirm",
        ])
        .args(["--actor", actor, "--runtime", "github.copilot"])
        .arg("--runtime-binary")
        .arg(binary)
        .arg("--data-dir")
        .arg(data_dir)
        .current_dir(home.path());
    crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(120))
        .expect("bounded installed setup command")
}

fn registry_text(data_dir: &std::path::Path) -> String {
    std::fs::read_to_string(data_dir.join("runtimes/registry.json")).unwrap_or_default()
}

/// Bullet 2: the strict Copilot/Grok admission refuses an unsigned
/// program through the real setup, and marks nothing. (Both sides
/// reject `--confirm-unsigned-runtime` at the command; the signed
/// admission half is the Copilot fetch fixture test.)
#[test]
fn real_iso_r6_join_unsigned_copilot_setup_refuses_and_marks_nothing() {
    // A plain dir, not a live Prod: the real setup child is the only
    // store user, so no in-process service can hold the store while
    // the child reads the seeded authorization.
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let binary = unsigned_copilot(data);
    let refused = installed_setup(data, &binary, "human:tester");
    let refused_text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        refused_text.contains("selected_launch_unverified"),
        "unsigned setup must refuse the unverified launch: {refused_text}"
    );
    assert!(
        !registry_text(data).contains("\"github.copilot\""),
        "refused setup must not mark the runtime"
    );
}

/// Bullet 4, the leader's half: the elected leader may switch a
/// seat's model; any other agent may not.
#[test]
fn r6_join_leader_may_switch_a_seat_model() {
    let prod = Prod::new();
    newest_first_project(&prod);
    let lead = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "lead",
        "--role",
        "leader",
        "--runtime",
        "openai.codex",
        "--model",
        "new-model",
        "--task-title",
        "lead",
    ]);
    assert!(lead.status.success(), "{}", lead.stderr_str());
    let lead_id = spawned_id(&lead);
    let seat = prod.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--name",
        "reviewer",
        "--role",
        "reviewer",
        "--runtime",
        "openai.codex",
        "--seat",
    ]);
    assert!(seat.status.success(), "{}", seat.stderr_str());
    let reviewer_id = spawned_id(&seat);
    let acquire = prod.run_cli(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--actor",
        "human:tester",
        "--agent",
        lead_id.as_str(),
    ]);
    assert!(acquire.status.success(), "{}", acquire.stderr_str());
    // A seat that is not the leader cannot switch its own model.
    let reviewer_actor = format!("agent:{reviewer_id}");
    let refused = prod.run_cli(&[
        "agent",
        "set-model",
        "--agent",
        reviewer_id.as_str(),
        "--actor",
        reviewer_actor.as_str(),
        "--project",
        PROJECT,
        "--model",
        "old-model",
    ]);
    let refused_text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        refused.stderr_str()
    );
    assert!(
        !refused.status.success() && refused_text.contains("leader_required"),
        "only the leader may switch: {refused_text}"
    );
    // The leader's switch lands on the seat.
    let lead_actor = format!("agent:{lead_id}");
    let switched = prod.run_cli(&[
        "agent",
        "set-model",
        "--agent",
        reviewer_id.as_str(),
        "--actor",
        lead_actor.as_str(),
        "--project",
        PROJECT,
        "--model",
        "old-model",
    ]);
    assert!(switched.status.success(), "{}", switched.stderr_str());
    assert_eq!(
        seat_model_opt(prod.data_dir(), &reviewer_id).as_deref(),
        Some("old-model")
    );
}

/// Bullet 4, the person's half: marking a runtime ready stays with
/// a person — a setup with no human actor is refused outright.
#[test]
fn real_iso_r6_join_setup_without_a_human_actor_marks_nothing_ready() {
    // A plain dir, not a live Prod: the real setup child is the only
    // store user (see the unsigned-Copilot test above).
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let binary = unsigned_copilot(data);
    let out = installed_setup(data, &binary, "agent:tester");
    let out_text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out_text.contains("setup_person_only") && out_text.contains("--actor human:<name>"),
        "nonhuman setup must name its actor rule: {out_text}"
    );
    assert!(
        !registry_text(data).contains("\"github.copilot\""),
        "actor-less setup must not mark the runtime"
    );
}

/// The six runtimes of the joined registry.
const JOINED_RUNTIMES: &[&str] = &[
    "openai.codex",
    "github.copilot",
    "meta.muse",
    "google.agy",
    "xai.grok",
    "pi.pi",
];

/// Bullet 5: the joined registry carries every runtime of both
/// sides, and the doctor reports every one of them.
#[test]
fn r6_join_doctor_reports_all_six_runtimes() {
    let prod = Prod::new();
    let dir = prod.data_dir();
    std::fs::create_dir_all(dir.join("runtimes")).unwrap();
    let rows: Vec<String> = JOINED_RUNTIMES
        .iter()
        .map(|id| {
            format!(r#"{{"id":"{id}","state":"READY","path":"/bin/true","plugin_version":"1.0"}}"#)
        })
        .collect();
    std::fs::write(
        dir.join("runtimes/registry.json"),
        format!("{{\"version\":1,\"runtimes\":[{}]}}", rows.join(",")),
    )
    .unwrap();
    let out = prod.run_cli(&["doctor", "--no-canary"]);
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        out.stderr_str()
    );
    for id in JOINED_RUNTIMES {
        assert!(
            text.contains(&format!("\"runtime\":\"{id}\"")),
            "doctor must report {id}: {}",
            &text[..text.len().min(2000)]
        );
    }
}
