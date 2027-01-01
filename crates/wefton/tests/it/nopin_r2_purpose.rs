//! With stand-in programs
//! of Muse and agy on Linux, a seat can be given every model that
//! their live lists show, and every level of it, through `agent spawn`
//! and `agent set-model`. The stubs below emit the live lists; the
//! real discovery parser reads them; the real commands take every
//! parsed pair. (The dispatcher's choice and the policy serve the same
//! pairs: `dispatch_choice_tests::live_lists_reach_choice_and_policy`.)
#![cfg(target_os = "linux")]

use crate::harness;
use std::collections::BTreeMap;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::JsonValue;

const PROJECT: &str = "project_c0000000000000000000000000000001";
const ACTOR: &str = "human:purpose";
const LEAD: &str = "agent_c0000000000000000000000000000003";

/// The stand-in `muse exec --list-models` output: the live model list.
const MUSE_LIST: &str = "muse-spark-1.3\nmuse-ember-1.1\n";
/// The stand-in `muse exec --help` output: the live level list.
const MUSE_HELP: &str = "      --reasoning-effort <EFFORT>\n          Meta reasoning effort: none|minimal|low|medium|high|xhigh|max|ultra\n          (default: high; alias: --effort)\n";
/// The stand-in `antigravity models` output: two variant bases (one
/// with a newer-version level, `max`) and one plain row.
const AGY_MODELS: &str = "gemini-4-neon-high\tGemini Neon (High)\ngemini-4-neon-max\tGemini Neon (Max)\ngemini-4-pulse-low\tGemini Pulse (Low)\ngemini-4-pulse-medium\tGemini Pulse (Medium)\ngemini-4-pulse-high\tGemini Pulse (High)\ngemini-4-pulse-xhigh\tGemini Pulse (XHigh)\ngemini-2-rover\tGemini Rover\n";
/// The stand-in `antigravity --help` output: levels for plain rows.
const AGY_HELP: &str =
    "      --effort <EFFORT>\n          Session effort (low|medium|high|xhigh)\n";

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|word| word.to_string()).collect()
}

fn version_handler(
    _: &[String],
    _: &GlobalContext,
    _out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn run_cli(
    argv: &[String],
) -> Result<
    (wefton_cli::cli_output::ExitCode, String, String),
    wefton_foundation::core_error::WeftonError,
> {
    let context = wefton::context_command::resolve_installed_context(argv)?;
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let exit = wefton_cli::compose::run_installed_command_with_handlers(
        argv,
        context,
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    )
    .map_err(|failure| failure.cause)?;
    Ok((
        exit,
        String::from_utf8(stdout).expect("stdout is UTF-8"),
        String::from_utf8(stderr).expect("stderr is UTF-8"),
    ))
}

fn run_ok(argv: &[String]) -> String {
    let (exit, stdout, stderr) =
        run_cli(argv).unwrap_or_else(|error| panic!("{argv:?}: {error:?}"));
    assert_eq!(
        exit,
        wefton_cli::cli_output::ExitCode::Success,
        "exit 0: stdout={stdout:?} stderr={stderr:?}"
    );
    assert!(stderr.is_empty(), "no stderr on success: {stderr:?}");
    stdout
}

/// A stand-in program: answers its subcommands with the fixed live
/// lists, like the vendor's program would.
fn write_stub(dir: &std::path::Path, name: &str, script: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    wefton_testkit::exec_fixture::write_executable(&path, script.as_bytes(), 0o700).unwrap();
    path
}

fn muse_stub(dir: &std::path::Path) -> std::path::PathBuf {
    write_stub(
        dir,
        "muse",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = exec ] && [ \"$2\" = --list-models ]; then printf '%b' {list:?}; elif [ \"$1\" = exec ]; then printf '%b' {help:?}; else echo unexpected \"$@\" >&2; exit 9; fi\n",
            list = MUSE_LIST,
            help = MUSE_HELP,
        ),
    )
}

fn agy_stub(dir: &std::path::Path) -> std::path::PathBuf {
    write_stub(
        dir,
        "antigravity",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = models ]; then printf '%b' {models:?}; elif [ \"$1\" = --help ]; then printf '%b' {help:?}; else echo unexpected \"$@\" >&2; exit 9; fi\n",
            models = AGY_MODELS,
            help = AGY_HELP,
        ),
    )
}

fn run_stdout(program: &std::path::Path, args: &[&str]) -> String {
    let out = wefton_testkit::command_from(program)
        .args(args)
        .output()
        .expect("the stand-in answers");
    assert!(out.status.success(), "{program:?} {args:?}: {out:?}");
    String::from_utf8(out.stdout).expect("UTF-8 list")
}

/// The live lists, read from the stand-ins by the real discovery
/// parser: (runtime, label, program id, levels).
fn live_pairs() -> Vec<(String, String, String, Vec<String>)> {
    use wefton_models::models_catalog::{DiscoveryParser, listed_efforts, parse_discovery};
    let dir = wefton_testkit::TempDir::new("nopin-r2-purpose");
    let muse = muse_stub(dir.as_ref());
    let agy = agy_stub(dir.as_ref());
    let mut pairs = Vec::new();
    let list = run_stdout(&muse, &["exec", "--list-models"]);
    let help = run_stdout(&muse, &["exec", "--help"]);
    let levels = listed_efforts(&help).expect("muse levels parse");
    assert!(!levels.is_empty(), "the live list shows levels");
    assert!(
        levels.iter().any(|level| level == "ultra"),
        "beyond-scale tiers count too: {levels:?}"
    );
    for line in list.lines() {
        let id = line.trim();
        assert!(!id.is_empty());
        pairs.push((
            "meta.muse".to_owned(),
            id.to_owned(),
            id.to_owned(),
            levels.clone(),
        ));
    }
    let models = run_stdout(&agy, &["models"]);
    let help = run_stdout(&agy, &["--help"]);
    let session_levels = listed_efforts(&help).expect("agy levels parse");
    let rows =
        parse_discovery(DiscoveryParser::TabEffortLines, &models, "agy").expect("agy rows parse");
    assert!(!rows.is_empty(), "the live list shows rows");
    for row in rows {
        // Rows without variants take the session levels, like the
        // discoverer merges them (`one_shot::models`).
        let levels = if row.efforts.is_empty() {
            session_levels.clone()
        } else {
            row.efforts.clone()
        };
        pairs.push((
            "google.agy".to_owned(),
            row.model.clone(),
            row.cli_id.clone(),
            levels,
        ));
    }
    pairs
}

fn setup(pairs: &[(String, String, String, Vec<String>)]) -> harness::Prod {
    let h = harness::Prod::new();
    let text = |value: &str| JsonValue::String(value.into());
    // A project that can spawn: a confirmed launch policy, READY
    // runtimes, and the effect authorization.
    h.state_inputs()
        .state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::from([
                    ("name".into(), text("purpose")),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                    (
                        "repo".into(),
                        text(h.data_dir().join("repo").to_str().unwrap()),
                    ),
                    (
                        "policyRevision".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                    ),
                    (
                        "policy".into(),
                        JsonValue::Object(BTreeMap::from([
                            (
                                "sandbox".into(),
                                JsonValue::Object(BTreeMap::from([(
                                    "network".into(),
                                    text("none"),
                                )])),
                            ),
                            (
                                "limits".into(),
                                JsonValue::Object(BTreeMap::from([(
                                    "runner".into(),
                                    JsonValue::Object(BTreeMap::from([(
                                        "auto_start".into(),
                                        JsonValue::Bool(false),
                                    )])),
                                )])),
                            ),
                        ])),
                    ),
                ]),
            },
        )
        .expect("seed project insert");
    h.state_inputs()
        .state
        .store()
        .insert(
            "effect-authorization",
            &wefton_state_ports::store::InsertRecord {
                id: "current".into(),
                fields: BTreeMap::from([
                    (
                        "authorizationRevision".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                    ),
                    ("roleGrants".into(), JsonValue::Object(BTreeMap::new())),
                ]),
            },
        )
        .expect("seed authorization insert");
    for dir in ["locks", "repo", "worktrees"] {
        std::fs::create_dir_all(h.data_dir().join(dir)).unwrap();
    }
    // Both stand-in runtimes READY, through the real inventory.
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(h.data_dir()).unwrap();
    for id in ["meta.muse", "google.agy"] {
        let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
            &format!(
                r#"{{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{{"id":"{id}"}},"spec":{{"transport":{{"driver":"native-rpc"}}}}}}"#
            ),
            wefton_plugin_rules::manifest::ManifestFormat::Json,
        )
        .unwrap();
        wefton_plugins::registry::n01_runtime_ready::mark_ready(
            &fs,
            &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
                id,
                plugin_version: "1.0.0",
                binary_path: "/opt/fixture/bin/cli",
                digest: "digest",
                manifest: &manifest,
                actor: ACTOR,
                tested_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
                data_dir_identity: "",
                schema_hash: None,
                source_path: None,
                outside_sandbox: true,
            },
        )
        .unwrap();
    }
    let catalog = JsonValue::Array(
        pairs
            .iter()
            .map(|(runtime, label, id, levels)| {
                let cli = if runtime.contains("muse") {
                    "muse"
                } else {
                    "agy"
                };
                JsonValue::Object(BTreeMap::from([
                    ("model".into(), text(label)),
                    ("cli".into(), text(cli)),
                    ("cliId".into(), text(id)),
                    (
                        "efforts".into(),
                        JsonValue::Array(levels.iter().map(|level| text(level)).collect()),
                    ),
                ]))
            })
            .collect(),
    );
    h.state_inputs()
        .state
        .store()
        .insert(
            "model-policy",
            &wefton_state_ports::store::InsertRecord {
                id: "policy".into(),
                fields: BTreeMap::from([("catalog".into(), catalog)]),
            },
        )
        .expect("seed model catalog");
    // The leader's own seat: a seated row queues no turn and launches
    // nothing; the test elects it with `leader acquire`.
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: LEAD.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(PROJECT)),
                    ("role".into(), text("leader")),
                    ("name".into(), text("lead")),
                    ("runtimePluginId".into(), text("openai.codex")),
                    ("status".into(), text("IDLE")),
                    ("createdAt".into(), text("2024-01-01T00:00:00.000Z")),
                ]),
            },
        )
        .expect("seed leader insert");
    h
}

fn stored_pair(h: &harness::Prod, agent: &str) -> (Option<String>, Option<String>) {
    let row = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .get("agents", agent)
        .expect("read agent")
        .expect("agent row");
    let field = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    (field("modelId"), field("effort"))
}

/// Spawn and set every model and effort pair through the commands.
#[test]
fn every_live_pair_reaches_spawn_and_set_model() {
    let pairs = live_pairs();
    // Two Muse models, three agy rows; the newer-version `max` level
    // folds into its base instead of a phantom row.
    assert_eq!(pairs.len(), 5, "{pairs:?}");
    let h = setup(&pairs);
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    // Elect the seated leader; spawns name it as their sender.
    run_ok(&words(&[
        "leader",
        "acquire",
        "--agent",
        LEAD,
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--data-dir",
        &data_dir,
    ]));
    // `agent set-model` proves itself on the seats `agent spawn`
    // made: re-setting the same pair on each newborn seat.
    let mut spawned = 0;
    for (runtime, label, id, levels) in &pairs {
        assert!(!levels.is_empty(), "{runtime} {label} shows levels");
        for level in levels {
            // `agent spawn` takes the pair and stores the program id.
            let name = format!("w-{spawned}");
            spawned += 1;
            let spawned_seat = run_ok(&words(&[
                "agent",
                "spawn",
                "--project",
                PROJECT,
                "--actor",
                ACTOR,
                "--name",
                &name,
                "--role",
                "worker",
                "--task-title",
                "purpose",
                "--runtime",
                runtime,
                "--model",
                label,
                "--effort",
                level,
                "--from",
                LEAD,
                "--data-dir",
                &data_dir,
            ]));
            // Read the exact seat returned by spawn instead of decoding
            // every earlier seat for each additional effort level.
            let answer: serde_json::Value = serde_json::from_str(&spawned_seat).unwrap();
            let born = h
                .state_inputs()
                .state
                .project_store(PROJECT)
                .expect("production project store")
                .get("agents", answer["agentId"].as_str().unwrap())
                .expect("read agent")
                .expect("the spawned seat");
            assert_eq!(born.fields.get("name"), Some(&JsonValue::String(name)));
            assert_eq!(
                (
                    born.fields.get("modelId").cloned(),
                    born.fields.get("effort").cloned()
                ),
                (
                    Some(JsonValue::String(id.clone())),
                    Some(JsonValue::String(level.clone()))
                ),
                "{runtime} {label} {level}: spawn stores the program id"
            );
            // `agent set-model` takes the same pair on the newborn
            // seat (re-setting proves the path accepts it).
            let born_id = born.id.clone();
            run_ok(&words(&[
                "agent",
                "set-model",
                &born_id,
                "--model",
                label,
                "--effort",
                level,
                "--actor",
                ACTOR,
                "--project",
                PROJECT,
                "--data-dir",
                &data_dir,
            ]));
            assert_eq!(
                stored_pair(&h, &born_id),
                (Some(id.clone()), Some(level.clone())),
                "{runtime} {label} {level}: the seat keeps the program id"
            );
        }
    }
}
