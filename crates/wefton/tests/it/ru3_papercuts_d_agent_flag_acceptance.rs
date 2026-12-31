//! ACCEPTANCE:
//!
//! `agent retire`, `agent set-model` and `agent resume` accept the agent as
//! `--agent <id-or-name>` as well as one positional id, and their `--help`
//! lists every flag the parser accepts. Every test enters through the
//! installed CLI dispatch against a temp data dir with agents seeded through
//! the production store.
#![cfg(target_os = "linux")]

use crate::harness;
use std::collections::BTreeMap;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

const PROJECT: &str = "project_d0000000000000000000000000000001";
const ACTOR: &str = "human:ru3d";
const POSITIONAL: &str = "agent_d0000000000000000000000000000011";
const FLAG: &str = "agent_d0000000000000000000000000000022";
const BOTH: &str = "agent_d0000000000000000000000000000033";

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

fn setup() -> harness::Prod {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    h
}

fn insert_agent(h: &harness::Prod, id: &str) {
    let text = |value: &str| JsonValue::String(value.into());
    let fields = BTreeMap::from([
        ("projectId".into(), text(PROJECT)),
        ("role".into(), text("worker")),
        ("runtimePluginId".into(), text("runtime")),
        ("status".into(), text("IDLE")),
        ("createdAt".into(), text("2024-01-01T00:00:00.000Z")),
        (
            "modelSelection".into(),
            JsonValue::Object(BTreeMap::from([
                ("model".into(), text("cell")),
                ("effort".into(), text("cell")),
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

fn seed_model_catalog(h: &harness::Prod) {
    let ports = &h.state_inputs().state;
    let catalog = JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
        ("model".into(), JsonValue::String("model-one".into())),
        ("cli".into(), JsonValue::String("runtime".into())),
        ("cliId".into(), JsonValue::String("model/1".into())),
        (
            "efforts".into(),
            JsonValue::Array(vec![JsonValue::String("high".into())]),
        ),
    ]))]);
    if ports
        .store()
        .get("model-policy", "policy")
        .unwrap()
        .is_some()
    {
        ports
            .store()
            .update("model-policy", "policy", None, &mut |row| {
                row.fields.insert("catalog".into(), catalog.clone());
                Ok(None)
            })
            .unwrap();
    } else {
        ports
            .store()
            .insert(
                "model-policy",
                &wefton_state_ports::store::InsertRecord {
                    id: "policy".into(),
                    fields: BTreeMap::from([("catalog".into(), catalog)]),
                },
            )
            .unwrap();
    }
}

fn agent_row(h: &harness::Prod, id: &str) -> wefton_state_ports::store::StoredRecord {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .get("agents", id)
        .expect("agent row reads")
        .unwrap_or_else(|| panic!("agent row {id} exists"))
}

#[allow(clippy::type_complexity)]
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

/// The two forms print the same JSON: only the agent id differs.
fn assert_same_json(
    positional_stdout: &str,
    flag_stdout: &str,
    positional_id: &str,
    flag_id: &str,
) {
    let normalized = |stdout: &str, id: &str| {
        let mut value: serde_json::Value =
            serde_json::from_str(stdout).expect("one JSON object per form");
        let text = serde_json::to_string(&value).expect("JSON reserializes");
        let swapped = text.replace(id, "<AGENT>");
        value = serde_json::from_str(&swapped).expect("normalized JSON parses");
        value
    };
    assert_eq!(
        normalized(positional_stdout, positional_id),
        normalized(flag_stdout, flag_id),
        "positional and --agent forms print the same JSON"
    );
}

#[test]
fn ru3_d_retire_accepts_agent_flag() {
    let h = setup();
    insert_agent(&h, POSITIONAL);
    insert_agent(&h, FLAG);
    insert_agent(&h, BOTH);
    let data_dir = h.data_dir().to_string_lossy().into_owned();

    let positional = run_ok(&words(&[
        "agent",
        "retire",
        POSITIONAL,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    let flag = run_ok(&words(&[
        "agent",
        "retire",
        "--agent",
        FLAG,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    assert_same_json(&positional, &flag, POSITIONAL, FLAG);
    let retired: serde_json::Value = serde_json::from_str(&flag).expect("retire prints JSON");
    assert_eq!(retired["agentId"], serde_json::Value::String(FLAG.into()));
    assert_eq!(
        retired["status"],
        serde_json::Value::String("RETIRED".into())
    );
    assert_eq!(
        agent_row(&h, FLAG).fields.get("status"),
        Some(&JsonValue::String("RETIRED".into())),
        "--agent form retires the agent in the store"
    );

    // A flag and a positional that agree name the same agent.
    let both = run_ok(&words(&[
        "agent",
        "retire",
        "--agent",
        BOTH,
        BOTH,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    let retired: serde_json::Value = serde_json::from_str(&both).expect("retire prints JSON");
    assert_eq!(retired["agentId"], serde_json::Value::String(BOTH.into()));
    assert_eq!(
        agent_row(&h, BOTH).fields.get("status"),
        Some(&JsonValue::String("RETIRED".into()))
    );
}

#[test]
fn ru3_d_set_model_accepts_agent_flag() {
    let h = setup();
    seed_model_catalog(&h);
    insert_agent(&h, POSITIONAL);
    insert_agent(&h, FLAG);
    insert_agent(&h, BOTH);
    let data_dir = h.data_dir().to_string_lossy().into_owned();

    let positional = run_ok(&words(&[
        "agent",
        "set-model",
        POSITIONAL,
        "--model",
        "model/1",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    let flag = run_ok(&words(&[
        "agent",
        "set-model",
        "--agent",
        FLAG,
        "--model",
        "model/1",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    assert_same_json(&positional, &flag, POSITIONAL, FLAG);
    let updated: serde_json::Value = serde_json::from_str(&flag).expect("set-model prints JSON");
    assert_eq!(updated["id"], serde_json::Value::String(FLAG.into()));
    assert_eq!(
        updated["modelId"],
        serde_json::Value::String("model/1".into())
    );
    assert_eq!(
        agent_row(&h, FLAG).fields.get("modelId"),
        Some(&JsonValue::String("model/1".into())),
        "--agent form updates the model in the store"
    );

    // A flag and a positional that agree name the same agent.
    let both = run_ok(&words(&[
        "agent",
        "set-model",
        "--agent",
        BOTH,
        BOTH,
        "--model",
        "model/1",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    let updated: serde_json::Value = serde_json::from_str(&both).expect("set-model prints JSON");
    assert_eq!(
        updated["modelId"],
        serde_json::Value::String("model/1".into())
    );
}

#[test]
fn ru3_d_resume_accepts_agent_flag() {
    let h = setup();
    for id in [POSITIONAL, FLAG, BOTH] {
        insert_agent(&h, id);
        h.state_inputs()
            .state
            .project_store(PROJECT)
            .expect("production project store")
            .update("agents", id, None, &mut |row| {
                row.fields.insert("paused".into(), JsonValue::Bool(true));
                row.fields.insert(
                    "consecutiveFailures".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(3)),
                );
                Ok(None)
            })
            .expect("pause the seeded agent");
    }
    let data_dir = h.data_dir().to_string_lossy().into_owned();

    let positional = run_ok(&words(&[
        "agent",
        "resume",
        POSITIONAL,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    let flag = run_ok(&words(&[
        "agent",
        "resume",
        "--agent",
        FLAG,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    assert_same_json(&positional, &flag, POSITIONAL, FLAG);
    let health: serde_json::Value = serde_json::from_str(&flag).expect("resume prints JSON");
    assert_eq!(health["agentId"], serde_json::Value::String(FLAG.into()));
    assert_eq!(health["paused"], serde_json::Value::Bool(false));
    assert_eq!(
        agent_row(&h, FLAG).fields.get("paused"),
        Some(&JsonValue::Bool(false)),
        "--agent form resumes the agent in the store"
    );

    // A flag and a positional that agree name the same agent.
    let both = run_ok(&words(&[
        "agent",
        "resume",
        "--agent",
        BOTH,
        BOTH,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    let health: serde_json::Value = serde_json::from_str(&both).expect("resume prints JSON");
    assert_eq!(health["paused"], serde_json::Value::Bool(false));
}

#[test]
fn ru3_d_agent_flag_positional_conflict() {
    let h = setup();
    seed_model_catalog(&h);
    insert_agent(&h, POSITIONAL);
    insert_agent(&h, FLAG);
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    let before = [POSITIONAL, FLAG].map(|id| agent_row(&h, id));

    // A flag and a positional that disagree are refused with the stable
    // reason in both languages, before any state change.
    for argv in [
        words(&[
            "agent",
            "retire",
            "--agent",
            POSITIONAL,
            FLAG,
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
            "--data-dir",
            &data_dir,
        ]),
        words(&[
            "agent",
            "set-model",
            "--agent",
            POSITIONAL,
            FLAG,
            "--route-default",
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
            "--data-dir",
            &data_dir,
        ]),
        words(&[
            "agent",
            "resume",
            "--agent",
            POSITIONAL,
            FLAG,
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
            "--data-dir",
            &data_dir,
        ]),
    ] {
        let error = match run_cli(&argv) {
            Ok((exit, stdout, stderr)) => panic!(
                "conflicting refs must fail, got {exit:?}: stdout={stdout:?} stderr={stderr:?}"
            ),
            Err(error) => error,
        };
        assert!(
            !error.message.contains(POSITIONAL),
            "conflict must not echo flag input"
        );
        assert!(
            !error.message.contains(FLAG),
            "conflict must not echo positional input"
        );
        assert_eq!(error.code, ErrorCode::InvalidInput, "conflict code");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("agent_ref_conflict".into())),
            "stable conflict reason"
        );
        assert!(
            error.message.contains("agent ref conflict") && error.message.contains("--agent"),
            "english: {}",
            error.message
        );
        assert!(
            error.message.contains("參照衝突") && error.message.contains("位置參數"),
            "zh-TW: {}",
            error.message
        );
    }

    for (id, row) in [POSITIONAL, FLAG].into_iter().zip(before) {
        assert_eq!(
            agent_row(&h, id),
            row,
            "the refused conflict changes no agent state"
        );
    }
}

#[test]
fn ru3_d_missing_agent_names_both_spellings() {
    wefton_testkit::test_lang::pin_process_lang();
    let h = setup();
    let data_dir = h.data_dir().to_string_lossy().into_owned();
    for (verb, base) in [
        ("retire", "agent retire takes one agent id or name"),
        ("set-model", "agent set-model takes one agent"),
        ("resume", "agent resume takes one agent"),
    ] {
        let argv = words(&[
            "agent",
            verb,
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
            "--data-dir",
            &data_dir,
        ]);
        let (exit, stdout, stderr) = run_cli(&argv).expect("usage errors stay on Ok");
        assert_eq!(
            exit,
            wefton_cli::cli_output::ExitCode::UsageError,
            "{verb} without a ref is a usage error"
        );
        assert!(stdout.is_empty(), "{verb} usage error prints no stdout");
        assert!(
            stderr.contains(base)
                && stderr.contains("--agent <id-or-name>")
                && stderr.contains("one positional id"),
            "{verb} names both spellings: {stderr:?}"
        );
    }
}

#[test]
fn ru3_d_help_lists_agent_flags() {
    for (verb, flags) in [
        (
            "retire",
            &[
                "--agent",
                "--actor",
                "--project",
                "--keep-refs",
                "--keep-state",
            ][..],
        ),
        (
            "set-model",
            &[
                "--agent",
                "--actor",
                "--project",
                "--model",
                "--effort",
                "--route-default",
            ][..],
        ),
        ("resume", &["--agent", "--actor", "--project"][..]),
    ] {
        let argv = words(&["agent", verb, "--help"]);
        let (exit, stdout, stderr) = run_cli(&argv).expect("help resolves");
        assert_eq!(
            exit,
            wefton_cli::cli_output::ExitCode::Success,
            "{verb} --help succeeds"
        );
        assert!(stderr.is_empty(), "{verb} --help prints no stderr");
        for flag in flags {
            assert!(
                stdout.contains(flag),
                "{verb} --help lists {flag}: {stdout:?}"
            );
        }
    }
}
