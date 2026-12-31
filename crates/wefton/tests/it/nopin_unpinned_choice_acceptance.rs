//! ACCEPTANCE:
//!
//! No runtime is fixed to one model or one effort: every model and every
//! effort the vendor's program offers can be used, and what is shown is
//! what works. Every test enters through the installed CLI dispatch
//! against a temp data dir with the project, the model catalogue, and
//! the agents seeded through the production store.
//!
//! The incident: `agent set-model <worker> --model muse-spark-1.3
//! --effort max` was refused with "effort is not supported by
//! meta.muse on this system; valid efforts: high" although the model
//! catalogue lists eight levels for the model.
#![cfg(target_os = "linux")]

use crate::harness;
use std::collections::BTreeMap;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::JsonValue;

const PROJECT: &str = "project_a0000000000000000000000000000001";
const ACTOR: &str = "human:nopin";
const MUSE_W1: &str = "agent_a0000000000000000000000000000001";
const MUSE_W2: &str = "agent_a0000000000000000000000000000002";
const AGY_W: &str = "agent_a0000000000000000000000000000003";
const LEAD: &str = "agent_a0000000000000000000000000000004";
const TASK: &str = "task_nopin00000000000000000000000001";

const MUSE_LEVELS: [&str; 8] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];
const AGY_LEVELS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];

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
    let (exit, stdout, stderr) = run_cli(argv).expect("installed dispatch succeeds");
    assert_eq!(
        exit,
        wefton_cli::cli_output::ExitCode::Success,
        "exit 0: stdout={stdout:?} stderr={stderr:?}"
    );
    assert!(stderr.is_empty(), "no stderr on success: {stderr:?}");
    stdout
}

fn setup() -> harness::Prod {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let text = |value: &str| JsonValue::String(value.into());
    let row = |runtime: &str, model: &str, cli_id: Option<&str>, efforts: &[&str]| {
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
    };
    // The rows the programs' own lists yield: Muse ids equal their
    // labels; agy rows carry the program id separately from the label.
    let catalog = JsonValue::Array(vec![
        row(
            "muse",
            "muse-spark-1.3",
            Some("muse-spark-1.3"),
            &MUSE_LEVELS,
        ),
        row(
            "muse",
            "muse-ember-1.1",
            Some("muse-ember-1.1"),
            &MUSE_LEVELS,
        ),
        row(
            "agy",
            "gemini neon",
            Some("gemini-4-neon"),
            &["low", "medium", "high", "xhigh"],
        ),
        row(
            "agy",
            "claude sonnet 5.5",
            Some("claude-sonnet-5-5"),
            &["low", "medium", "high"],
        ),
        row(
            "agy",
            "orchestrator (neon)",
            Some("gemini-pro-orchestrator-neon"),
            &AGY_LEVELS,
        ),
        row("agy", "quiet-row", Some("quiet-row"), &[]),
    ]);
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
    insert_agent(&h, MUSE_W1, "meta.muse", "muse-spark-1.3", "low");
    insert_agent(&h, MUSE_W2, "meta.muse", "muse-ember-1.1", "low");
    insert_agent(&h, AGY_W, "google.agy", "gemini neon", "low");
    insert_agent(&h, LEAD, "openai.codex", "gpt 6.1 terra", "high");
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: TASK.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("READY")),
                    ("title".into(), text("nopin ask")),
                ]),
            },
        )
        .expect("seed task insert");
    h
}

fn insert_agent(h: &harness::Prod, id: &str, runtime: &str, model: &str, effort: &str) {
    let text = |value: &str| JsonValue::String(value.into());
    let fields = BTreeMap::from([
        ("projectId".into(), text(PROJECT)),
        ("role".into(), text("worker")),
        ("runtimePluginId".into(), text(runtime)),
        ("status".into(), text("IDLE")),
        ("createdAt".into(), text("2024-01-01T00:00:00.000Z")),
        ("modelId".into(), text(model)),
        ("effort".into(), text(effort)),
        (
            "modelSelection".into(),
            JsonValue::Object(BTreeMap::from([
                ("model".into(), text("explicit")),
                ("effort".into(), text("explicit")),
            ])),
        ),
    ]);
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .expect("seed agent insert");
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
    let text = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    (text("modelId"), text("effort"))
}

fn set_model(data_dir: &str, agent: &str, model: &str, effort: &str) -> String {
    run_ok(&words(&[
        "agent",
        "set-model",
        agent,
        "--model",
        model,
        "--effort",
        effort,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        data_dir,
    ]))
}

fn set_model_refusal(data_dir: &str, agent: &str, model: &str, effort: &str) -> String {
    match run_cli(&words(&[
        "agent",
        "set-model",
        agent,
        "--model",
        model,
        "--effort",
        effort,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        data_dir,
    ])) {
        Ok((exit, stdout, stderr)) => {
            panic!("set-model must be refused: exit={exit:?} stdout={stdout:?} stderr={stderr:?}")
        }
        Err(error) => error.message,
    }
}

#[test]
fn leaders_max_effort_command_succeeds() {
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    // The exact command from the incident: the catalogue lists max
    // for muse-spark-1.3, so the launch takes it.
    set_model(&data_dir, MUSE_W1, "muse-spark-1.3", "max");
    assert_eq!(
        stored_pair(&h, MUSE_W1),
        (Some("muse-spark-1.3".to_owned()), Some("max".to_owned()))
    );
}

#[test]
fn every_muse_level_reaches_set_model() {
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    for level in MUSE_LEVELS {
        set_model(&data_dir, MUSE_W1, "muse-spark-1.3", level);
        assert_eq!(
            stored_pair(&h, MUSE_W1).1,
            Some(level.to_owned()),
            "level {level}"
        );
    }
}

#[test]
fn every_agy_level_reaches_set_model() {
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    // The orchestrator row carries the session levels from the
    // program's help; the suffixed rows carry their own variants.
    for level in AGY_LEVELS {
        set_model(&data_dir, AGY_W, "orchestrator (neon)", level);
        assert_eq!(
            stored_pair(&h, AGY_W),
            (
                Some("gemini-pro-orchestrator-neon".to_owned()),
                Some(level.to_owned())
            ),
            "level {level}: the store keeps the program id, not the label"
        );
    }
    // The level a newer program version added parses and launches.
    set_model(&data_dir, AGY_W, "gemini neon", "xhigh");
    assert_eq!(
        stored_pair(&h, AGY_W).1,
        Some("xhigh".to_owned()),
        "newer level xhigh"
    );
}

#[test]
fn unknown_level_is_refused_with_what_the_row_takes() {
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    let message = set_model_refusal(&data_dir, MUSE_W1, "muse-spark-1.3", "turbo");
    assert!(
        message.contains("valid efforts: none, minimal, low, medium, high, xhigh, max, ultra"),
        "{message}"
    );
    // Nothing was stored: the refusal happened before the change.
    assert_eq!(
        stored_pair(&h, MUSE_W1),
        (Some("muse-spark-1.3".to_owned()), Some("low".to_owned()))
    );
}

#[test]
fn row_without_a_level_takes_no_choice() {
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    let message = set_model_refusal(&data_dir, AGY_W, "quiet-row", "low");
    assert!(
        message.contains("takes no effort choice in this mode; run without --effort"),
        "{message}"
    );
    // The repair names an actor that may run it: the leader or a person.
    assert!(
        message.contains("--actor 'agent:<leader>|human:<name>'"),
        "{message}"
    );
}

fn fresh_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_millis();
    harness::time_fmt::iso_ms(i64::try_from(ms).expect("timestamp fits"))
}

fn seed_conversation(h: &harness::Prod, id: &str, model: &str, effort: &str) {
    let record = wefton_sessions::continuity::RuntimeSessionRecord {
        transport: "test".into(),
        runtime_session_id: format!("sess-{id}"),
        plugin_version: None,
        model: Some(model.to_owned()),
        effort: Some(effort.into()),
        write_access: wefton_execution_ports::transport::RuntimeWriteAccess::Write,
        cwd: std::path::PathBuf::from("/fixture/work"),
        instructions_digest: String::new(),
        role_prompt_sent: true,
        updated_at: fresh_now(),
    };
    wefton_sessions::continuity::put(h.state_inputs().state.as_ref(), Some(PROJECT), id, &record)
        .expect("seed stored conversation");
}

fn answer_lines(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("each answer line is JSON"))
        .collect()
}

#[test]
fn same_pair_resumes_changed_pair_starts_a_new_one() {
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    // The stored conversation runs spark-1.3 at low.
    seed_conversation(&h, MUSE_W1, "muse-spark-1.3", "low");
    // The same pair resumes it: the answer stays silent.
    let stdout = set_model(&data_dir, MUSE_W1, "muse-spark-1.3", "low");
    let lines = answer_lines(&stdout);
    assert_eq!(lines.len(), 1, "{stdout}");
    // A changed pair starts a new one at the next turn, and the
    // answer says so (one-shot binds the pair at open).
    let stdout = set_model(&data_dir, MUSE_W1, "muse-spark-1.3", "max");
    let lines = answer_lines(&stdout);
    assert_eq!(lines.len(), 2, "{stdout}");
    assert_eq!(
        lines[1]["reason"],
        serde_json::Value::String("effort_restarts_next_turn".into()),
        "{stdout}"
    );
    let english = lines[1]["messageEn"].as_str().expect("english message");
    assert!(english.contains("new conversation"), "{english}");
}

fn run_ask(data_dir: &str, agent: &str, model: &str, effort: &str) -> String {
    run_ok(&words(&[
        "agent",
        "ask",
        "--agent",
        agent,
        "--task",
        "task_nopin00000000000000000000000001",
        "--task-text",
        "do the thing",
        "--model",
        model,
        "--effort",
        effort,
        "--from",
        LEAD,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        data_dir,
    ]))
}

#[test]
fn ask_with_the_seats_options_runs_the_dispatchers_choice() {
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    set_model(&data_dir, MUSE_W1, "muse-spark-1.3", "max");
    // The ask carries the same options the seat holds: the dispatcher's
    // choice proves them through the one core and the ask is queued.
    let stdout = run_ask(&data_dir, MUSE_W1, "muse-spark-1.3", "max");
    assert!(
        stdout.contains("muse-spark-1.3") && stdout.contains("max"),
        "{stdout}"
    );
}

#[test]
fn ask_with_other_options_keeps_the_seat_setting() {
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    set_model(&data_dir, MUSE_W1, "muse-spark-1.3", "max");
    let stdout = run_ask(&data_dir, MUSE_W1, "muse-spark-1.3", "low");
    let result: serde_json::Value = stdout
        .lines()
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("no ask receipt: {stdout}"));
    assert_eq!(result["model"], "muse-spark-1.3");
    assert_eq!(result["effort"], "low");
    assert_eq!(result["source"]["effort"], "flag");
    assert_eq!(
        stored_pair(&h, MUSE_W1),
        (Some("muse-spark-1.3".into()), Some("max".into())),
    );
}

#[test]
fn two_seats_hold_different_models_at_once() {
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    set_model(&data_dir, MUSE_W1, "muse-spark-1.3", "max");
    set_model(&data_dir, MUSE_W2, "muse-ember-1.1", "ultra");
    assert_eq!(
        stored_pair(&h, MUSE_W1),
        (Some("muse-spark-1.3".to_owned()), Some("max".to_owned()))
    );
    assert_eq!(
        stored_pair(&h, MUSE_W2),
        (Some("muse-ember-1.1".to_owned()), Some("ultra".to_owned()))
    );
}

#[test]
fn muselevel_refresh_keeps_grok_spark_separate_from_native_spark() {
    let h = setup();
    let root = h.data_dir();
    let data = root.to_str().unwrap();
    let spark = "muse-spark-1.3";
    let text = |s: &str| JsonValue::String(s.into());
    let row = |cli: &str, source: &str, levels: &[&str]| {
        JsonValue::Object(BTreeMap::from([
            ("cli".into(), text(cli)),
            ("model".into(), text(spark)),
            ("cliId".into(), text(spark)),
            (
                "efforts".into(),
                JsonValue::Array(levels.iter().map(|s| text(s)).collect()),
            ),
            ("discovery_source".into(), text(source)),
        ]))
    };
    let grok = row(
        "grok",
        wefton_models::models_catalog::LEVELS_SESSION_MODEL_SETTING,
        &["minimal", "low", "medium", "high", "xhigh", "max"],
    );
    let native = row("muse", "muse-default-fallback", &["high"]);
    h.state_inputs()
        .state
        .store()
        .update("model-policy", "policy", None, &mut |record| {
            record.fields.insert(
                "revision".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            );
            record.fields.insert(
                "assignments".into(),
                JsonValue::Object(BTreeMap::from([("leader".into(), JsonValue::Null)])),
            );
            record.fields.insert(
                "catalog".into(),
                JsonValue::Array(vec![grok.clone(), native.clone()]),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();

    set_model(data, MUSE_W1, spark, "high");
    let refusal = set_model_refusal(data, MUSE_W1, spark, "low");
    assert!(refusal.contains("valid efforts: high"), "{refusal}");
    let script = root.join("muse");
    wefton_testkit::exec_fixture::write_executable(&script, br#"#!/bin/sh
case "$*" in
  "exec --list-models") echo 'missing meta credentials' >&2; exit 1 ;;
  "exec --help") echo '  --reasoning-effort <EFFORT>  none|minimal|low|medium|high|xhigh|max|ultra' ;;
  "model-profile show muse-spark-1.3 --effort "*) printf 'model:  %s\neffort: %s\n' "$3" "$5" ;;
  *) exit 2 ;;
esac
"#, 0o700).unwrap();
    let registry = serde_json::json!({"version":1,"runtimes":[
        {"id":"meta.muse","state":"READY","path":script,"spec":{"model":{}}}
    ]});
    std::fs::create_dir_all(root.join("runtimes")).unwrap();
    std::fs::write(root.join("runtimes/registry.json"), registry.to_string()).unwrap();
    run_ok(&words(&[
        "maintenance",
        "--only",
        "models",
        "--actor",
        ACTOR,
        "--data-dir",
        data,
        "--json",
    ]));
    run_ok(&words(&[
        "agent",
        "set-model",
        "--agent",
        MUSE_W1,
        "--model",
        spark,
        "--effort",
        "low",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--data-dir",
        data,
    ]));
    assert_eq!(
        stored_pair(&h, MUSE_W1),
        (Some(spark.into()), Some("low".into()))
    );
    let shown = run_ok(&words(&["models", "list", "--data-dir", data]));
    assert!(shown.contains("xai.grok  muse-spark-1.3  [minimal, low, medium, high, xhigh, max] (session/new model setting)"), "{shown}");
    assert!(
        shown.contains(
            "meta.muse  muse-spark-1.3  [none, minimal, low, medium, high, xhigh, max, ultra]"
        ),
        "{shown}"
    );
}
