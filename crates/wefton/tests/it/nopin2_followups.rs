//! Hidden defaults, hold keys, and model-name endings, each
//! through the real entry (`agent spawn`, `models list`, a turn whose
//! stand-in writes down its arguments).
#![cfg(target_os = "linux")]

use crate::harness;
use std::collections::BTreeMap;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::JsonValue;

const PROJECT: &str = "project_d0000000000000000000000000000001";
const ACTOR: &str = "human:nopin2";
const LEAD: &str = "agent_d0000000000000000000000000000003";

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
    stdout
}

fn setup(catalog: JsonValue, runtimes: &[&str]) -> harness::Prod {
    let h = harness::Prod::new();
    let text = |value: &str| JsonValue::String(value.into());
    h.state_inputs()
        .state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::from([
                    ("name".into(), text("nopin2")),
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
                                JsonValue::Object(BTreeMap::from([
                                    (
                                        "routing".into(),
                                        JsonValue::Object(BTreeMap::from([(
                                            "allow_api_key_models".into(),
                                            JsonValue::Bool(runtimes.contains(&"pi.pi")),
                                        )])),
                                    ),
                                    (
                                        "runner".into(),
                                        JsonValue::Object(BTreeMap::from([(
                                            "auto_start".into(),
                                            JsonValue::Bool(false),
                                        )])),
                                    ),
                                ])),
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
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(h.data_dir()).unwrap();
    for id in runtimes {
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
    h.state_inputs()
        .state
        .store()
        .insert(
            "model-policy",
            &wefton_state_ports::store::InsertRecord {
                id: "policy".into(),
                fields: BTreeMap::from([
                    ("catalog".into(), catalog),
                    (
                        "assignments".into(),
                        JsonValue::Object(BTreeMap::from([("leader".into(), JsonValue::Null)])),
                    ),
                    (
                        "revision".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
                    ),
                ]),
            },
        )
        .expect("seed model catalog");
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

fn catalog_row(runtime: &str, model: &str, cli_id: Option<&str>, efforts: &[&str]) -> JsonValue {
    let text = |value: &str| JsonValue::String(value.into());
    let mut fields = BTreeMap::from([
        ("model".into(), text(model)),
        ("cli".into(), text(runtime)),
        (
            "efforts".into(),
            JsonValue::Array(efforts.iter().map(|level| text(level)).collect()),
        ),
    ]);
    if let Some(id) = cli_id {
        fields.insert("cliId".into(), text(id));
    }
    JsonValue::Object(fields)
}

fn default_catalog() -> JsonValue {
    JsonValue::Array(vec![
        catalog_row(
            "muse",
            "muse-spark-1.3",
            Some("muse-spark-1.3"),
            &["low", "high"],
        ),
        catalog_row(
            "agy",
            "gemini neon",
            Some("gemini-4-neon"),
            &["low", "high"],
        ),
        catalog_row(
            "codex",
            "gpt 6.1 terra",
            Some("gpt-6.1-terra"),
            &["low", "high"],
        ),
        catalog_row("grok", "grok-4.7", Some("grok-4.7"), &["medium"]),
        catalog_row("grok", "grok-4.7-medium", Some("grok-4.7-medium"), &[]),
        catalog_row("grok", "composer-2.5", Some("composer-2.5"), &[]),
        catalog_row(
            "copilot",
            "gpt-6.1-terra",
            Some("gpt-6.1-terra"),
            &["medium"],
        ),
        catalog_row("pi", "local", Some("local"), &["high"]),
    ])
}

fn acquire(data_dir: &str) {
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
        data_dir,
    ]));
}

fn spawn_unnamed(data_dir: &str, runtime: &str, name: &str) -> String {
    run_ok(&words(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--name",
        name,
        "--role",
        "worker",
        "--task-title",
        "nopin2",
        "--runtime",
        runtime,
        "--from",
        LEAD,
        "--data-dir",
        data_dir,
    ]))
}

fn spawn_named(data_dir: &str, runtime: &str, name: &str, model: &str, effort: &str) {
    run_ok(&words(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--name",
        name,
        "--role",
        "worker",
        "--task-title",
        "nopin2",
        "--runtime",
        runtime,
        "--model",
        model,
        "--effort",
        effort,
        "--from",
        LEAD,
        "--data-dir",
        data_dir,
    ]));
}

fn seat_named(h: &harness::Prod, name: &str) -> wefton_state_ports::store::StoredRecord {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .list("agents", &|_| true)
        .expect("list agents")
        .into_iter()
        .find(|row| row.fields.get("name") == Some(&JsonValue::String(name.into())))
        .expect("the spawned seat")
}

fn field(row: &wefton_state_ports::store::StoredRecord, key: &str) -> Option<String> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn write_stub(dir: &std::path::Path, name: &str, script: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    wefton_testkit::exec_fixture::write_executable(&path, script.as_bytes(), 0o700).unwrap();
    path
}

/// A stand-in that writes every argument, one per line.
fn argv_stub(dir: &std::path::Path, name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let log = dir.join(format!("{name}-argv"));
    let stub = write_stub(
        dir,
        name,
        &format!(
            "#!/bin/sh\nfor arg in \"$@\"; do printf '%s\\n' \"$arg\"; done > {log}\n",
            log = log.display()
        ),
    );
    (stub, log)
}

fn run_stub(program: &std::path::Path, args: &[String]) {
    let out = wefton_testkit::command_from(program)
        .args(args)
        .output()
        .expect("the stand-in runs");
    assert!(out.status.success(), "{program:?} {args:?}: {out:?}");
}

fn read_argv(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The arguments production launches this seat with: every branch asks
/// production code or production data, never a copy written in the test.
fn launch_argv(runtime: &str, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
    use wefton_foundation::core_error::JsonValue;
    let id = wefton_contracts::wire_model::WireModelId::resolve(runtime, &[], model);
    match runtime {
        "meta.muse" => wefton_transports::meta_muse::linux_args("test-prompt", id.as_ref(), effort),
        "google.agy" => wefton_transports::antigravity::argv_for(id.as_ref(), effort),
        // Codex launches its app-server from the native catalog template;
        // the model travels over RPC, never as an argv flag.
        "openai.codex" => {
            assert!(
                model.is_none() && effort.is_none(),
                "codex argv carries no choice: {model:?} {effort:?}"
            );
            let catalog = wefton_environment_rules::native_catalog::native_catalog().unwrap();
            let profile = catalog
                .profiles
                .iter()
                .find(|value| {
                    matches!(
                        value,
                        JsonValue::Object(row)
                            if row.get("runtime_id") == Some(&JsonValue::String("openai.codex".into()))
                                && row.get("mode") == Some(&JsonValue::String("app-server".into()))
                    )
                })
                .expect("codex app-server profile");
            match profile {
                JsonValue::Object(row) => match row.get("argv_template") {
                    Some(JsonValue::Array(args)) => args
                        .iter()
                        .map(|arg| match arg {
                            JsonValue::String(text) => text.clone(),
                            other => panic!("argv entry is a string: {other:?}"),
                        })
                        .collect(),
                    other => panic!("codex profile argv_template: {other:?}"),
                },
                other => panic!("codex profile is an object: {other:?}"),
            }
        }
        // Grok and Copilot launch over generic ACP on Linux: the manifest
        // resolves the seat's pair, or drops a missing half whole.
        "xai.grok" | "github.copilot" => {
            use wefton_transports::acp_manifest::{LaunchValues, launch_for, manifest_for};
            let manifest = manifest_for(runtime).expect("embedded manifest");
            launch_for(&manifest, &LaunchValues { model, effort })
                .expect("resolves")
                .args
        }
        "pi.pi" => wefton_transports::pi_pi::linux_args(),
        other => panic!("unknown runtime {other}"),
    }
}

#[test]
fn unnamed_seat_starts_without_model_or_level_flags() {
    let h = setup(
        default_catalog(),
        &[
            "meta.muse",
            "google.agy",
            "openai.codex",
            "xai.grok",
            "github.copilot",
            "pi.pi",
        ],
    );
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    acquire(&data_dir);
    std::fs::write(
        h.data_dir().join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    let dir = wefton_testkit::TempDir::new("nopin2-unnamed");
    for (runtime, name) in [
        ("meta.muse", "muse-bare"),
        ("google.agy", "agy-bare"),
        ("openai.codex", "codex-bare"),
        ("xai.grok", "grok-bare"),
        ("github.copilot", "copilot-bare"),
        ("pi.pi", "pi-bare"),
    ] {
        spawn_unnamed(&data_dir, runtime, name);
        let seat = seat_named(&h, name);
        if runtime == "pi.pi" {
            // One stored route is taken and named at spawn.
            assert_eq!(
                field(&seat, "modelId").as_deref(),
                Some("local"),
                "{runtime} did not take its route"
            );
        } else {
            assert_eq!(field(&seat, "modelId"), None, "{runtime} stored a model");
        }
        assert_eq!(field(&seat, "effort"), None, "{runtime} stored a level");
        let (stub, log) = argv_stub(dir.as_ref(), name);
        let argv = launch_argv(
            runtime,
            field(&seat, "modelId").as_deref(),
            field(&seat, "effort").as_deref(),
        );
        run_stub(&stub, &argv);
        let written = read_argv(&log);
        if runtime == "pi.pi" {
            // `--model wefton` is the relay's fixed virtual name, not a
            // vendor model choice.
            assert!(
                written
                    .windows(2)
                    .any(|pair| pair == ["--model", wefton_transports::pi_pi::PI_MODEL]),
                "pi keeps the relay model: {written:?}"
            );
        } else {
            assert!(
                !written.iter().any(|arg| arg == "--model"),
                "{runtime} wrote --model: {written:?}"
            );
        }
        assert!(
            !written
                .iter()
                .any(|arg| arg == "--effort" || arg == "--reasoning-effort"),
            "{runtime} wrote a level flag: {written:?}"
        );
    }
}

#[test]
fn chosen_seat_still_passes_its_pair() {
    let h = setup(default_catalog(), &["meta.muse", "google.agy"]);
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    acquire(&data_dir);
    spawn_named(
        &data_dir,
        "meta.muse",
        "muse-chosen",
        "muse-spark-1.3",
        "low",
    );
    spawn_named(&data_dir, "google.agy", "agy-chosen", "gemini neon", "high");
    let muse = seat_named(&h, "muse-chosen");
    let agy = seat_named(&h, "agy-chosen");
    assert_eq!(field(&muse, "modelId").as_deref(), Some("muse-spark-1.3"));
    assert_eq!(field(&muse, "effort").as_deref(), Some("low"));
    assert_eq!(field(&agy, "modelId").as_deref(), Some("gemini-4-neon"));
    assert_eq!(field(&agy, "effort").as_deref(), Some("high"));
    let muse_argv = launch_argv(
        "meta.muse",
        field(&muse, "modelId").as_deref(),
        field(&muse, "effort").as_deref(),
    );
    assert!(
        muse_argv
            .windows(2)
            .any(|pair| pair == ["--model", "muse-spark-1.3"])
    );
    assert!(
        muse_argv
            .windows(2)
            .any(|pair| pair == ["--reasoning-effort", "low"])
    );
    let agy_argv = launch_argv(
        "google.agy",
        field(&agy, "modelId").as_deref(),
        field(&agy, "effort").as_deref(),
    );
    assert!(
        agy_argv
            .windows(2)
            .any(|pair| pair == ["--model", "gemini-4-neon"])
    );
    assert!(agy_argv.windows(2).any(|pair| pair == ["--effort", "high"]));
}

#[test]
fn vendor_default_is_shown_from_the_program_or_not_told() {
    assert_eq!(
        wefton_contracts::model_ids::vendor_default_shown(Some("muse-ember-1.1")),
        "vendor default: muse-ember-1.1"
    );
    assert_eq!(
        wefton_contracts::model_ids::vendor_default_shown(None),
        "vendor default (not told)"
    );
    let h = setup(default_catalog(), &["meta.muse"]);
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    acquire(&data_dir);
    let spawned = spawn_unnamed(&data_dir, "meta.muse", "muse-shown");
    assert!(
        spawned.contains("vendor default (not told)"),
        "unnamed spawn shows the vendor default: {spawned}"
    );
}

#[test]
fn status_human_names_the_reported_pool_on_a_named_seat() {
    let h = setup(default_catalog(), &["google.agy"]);
    let data = h.data_dir().to_str().unwrap();
    acquire(data);
    spawn_named(data, "google.agy", "quota-seat", "gemini neon", "high");
    let seat = seat_named(&h, "quota-seat");
    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    store
        .insert(
            wefton_feature_ports::launch_judge::RUN_RECORDS,
            &wefton_state_ports::store::InsertRecord {
                id: "last-quota-seat-turn".into(),
                fields: BTreeMap::from([
                    ("agentId".into(), JsonValue::String(seat.id)),
                    ("runtimeId".into(), JsonValue::String("google.agy".into())),
                    ("action".into(), JsonValue::String("send_turn".into())),
                    (
                        "at".into(),
                        JsonValue::String("2026-01-01T00:00:00Z".into()),
                    ),
                    (
                        "tokensModel".into(),
                        JsonValue::String("reported-pool".into()),
                    ),
                ]),
            },
        )
        .unwrap();
    let shown = run_ok(&words(&["status", "--human", "--data-dir", data]));
    assert!(
        shown.contains(&format!("{PROJECT}/quota-seat (google.agy): reported-pool")),
        "{shown}"
    );
}

#[test]
fn hold_written_with_the_label_is_found_by_the_seat_id() {
    let h = setup(default_catalog(), &["google.agy"]);
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    acquire(&data_dir);
    spawn_named(&data_dir, "google.agy", "agy-held", "gemini neon", "high");
    let seat = seat_named(&h, "agy-held");
    let stored = field(&seat, "modelId").expect("seat stores the program id");
    assert_eq!(stored, "gemini-4-neon");
    let catalog = [wefton_contracts::launch_answer::CatalogRow {
        model: "gemini neon".into(),
        cli_id: Some("gemini-4-neon".into()),
        efforts: vec!["high".into()],
        namespace: "agy".into(),
    }];
    let names = wefton_contracts::model_ids::hold_names("google.agy", &catalog, &stored);
    assert!(
        names.iter().any(|name| name == "gemini neon"),
        "old label rows stay findable: {names:?}"
    );
    let hold = wefton_agents::runner_svc::RunnerHold {
        pool: "google.agy".into(),
        quota_group: "gemini neon".into(),
        class: "quota".into(),
        next_eligible: None,
        agent: None,
        note: None,
    };
    assert!(
        hold.covers_catalog(
            "agy-held",
            &wefton_contracts::model_ids::SeatPool::new("google.agy", None, Some(&stored), None),
            &catalog
        ),
        "a hold written with the label must cover the seat stored by id"
    );
}

#[test]
fn models_list_keeps_suffix_names_as_models() {
    let text = "x-pro\tX (Pro)\nx-mini\tX (Mini)\nx-flash\tX (Flash)\nx-max\tX (Max)\ngemini-4-neon-high\tGemini Neon (High)\ngemini-4-neon-max\tGemini Neon (Max)\n";
    let levels = wefton_models::models_catalog::listed_efforts(
        "--effort (possible values: low, medium, high, xhigh, max)",
    )
    .expect("vendor levels");
    let rows = wefton_models::models_catalog::parse_discovery_levels(
        wefton_models::models_catalog::DiscoveryParser::TabEffortLines,
        text,
        "agy",
        Some(&levels),
    )
    .expect("parses");
    let ids: Vec<_> = rows.iter().map(|row| row.cli_id.as_str()).collect();
    for id in ["x-pro", "x-mini", "x-flash", "x-max"] {
        assert!(ids.contains(&id), "{id} stays a model: {ids:?}");
    }
    let neon = rows
        .iter()
        .find(|row| row.cli_id == "gemini-4-neon")
        .expect("neon folds because its list says high and max are levels");
    assert!(neon.efforts.iter().any(|level| level == "high"));
    assert!(neon.efforts.iter().any(|level| level == "max"));

    let catalog = JsonValue::Array(vec![
        catalog_row("agy", "x-pro", Some("x-pro"), &[]),
        catalog_row("agy", "x-mini", Some("x-mini"), &[]),
        catalog_row("agy", "x-flash", Some("x-flash"), &[]),
        catalog_row("agy", "x-max", Some("x-max"), &[]),
        catalog_row("grok", "grok-4.7-medium", Some("grok-4.7-medium"), &[]),
        catalog_row("grok", "composer-2.5", Some("composer-2.5"), &[]),
    ]);
    let h = setup(catalog, &["google.agy", "xai.grok"]);
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    let listed = run_ok(&words(&[
        "models",
        "list",
        "--json",
        "--data-dir",
        &data_dir,
    ]));
    for id in [
        "x-pro",
        "x-mini",
        "x-flash",
        "x-max",
        "grok-4.7-medium",
        "composer-2.5",
    ] {
        assert!(listed.contains(id), "{id} in models list: {listed}");
    }
}

#[test]
fn pinned_reviewer_matches_the_catalogue_id() {
    let catalog = [wefton_contracts::launch_answer::CatalogRow {
        model: "gpt 6.1 terra".into(),
        cli_id: Some("gpt-6.1-terra".into()),
        efforts: vec!["high".into()],
        namespace: "codex".into(),
    }];
    assert!(wefton_contracts::model_ids::same_model(
        "openai.codex",
        &catalog,
        "gpt 6.1 terra",
        "gpt-6.1-terra"
    ));
}
