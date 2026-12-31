//! A catalogue row that offers no
//! effort level takes no choice at all — including the silent one.
//!
//! `agent set-model --model quiet-row --effort low` is refused with
//! "takes no effort choice in this mode; run without --effort", but
//! `agent set-model --model quiet-row` (no --effort, as the repair
//! advises) stores the shipped fallback `high` and the next turn runs
//! WITH `--effort high`. The repair advice contradicts what the launch
//! does, and the launch passes a level the row does not offer.
#![cfg(target_os = "linux")]

use crate::harness;
use std::collections::BTreeMap;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::JsonValue;

const PROJECT: &str = "project_b0000000000000000000000000000001";
const ACTOR: &str = "human:brk";
const AGY_W: &str = "agent_b0000000000000000000000000000001";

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
    let catalog = JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
        ("model".into(), text("quiet-row")),
        ("cli".into(), text("agy")),
        ("cliId".into(), text("quiet-row")),
        ("efforts".into(), JsonValue::Array(vec![])),
    ]))]);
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
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: AGY_W.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(PROJECT)),
                    ("role".into(), text("worker")),
                    ("runtimePluginId".into(), text("google.agy")),
                    ("status".into(), text("IDLE")),
                    ("createdAt".into(), text("2024-01-01T00:00:00.000Z")),
                    ("modelId".into(), text("quiet-row")),
                    (
                        "modelSelection".into(),
                        JsonValue::Object(BTreeMap::from([
                            ("model".into(), text("explicit")),
                            ("effort".into(), text("explicit")),
                        ])),
                    ),
                ]),
            },
        )
        .expect("seed agent insert");
    h
}

fn stored_effort(h: &harness::Prod) -> Option<String> {
    let row = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .get("agents", AGY_W)
        .expect("read agent")
        .expect("agent row");
    match row.fields.get("effort") {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

#[test]
fn effortless_row_with_named_effort_is_refused_control() {
    // Control: the explicit refusal works (this stays green).
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    match run_cli(&words(&[
        "agent",
        "set-model",
        AGY_W,
        "--model",
        "quiet-row",
        "--effort",
        "low",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ])) {
        Ok((exit, stdout, stderr)) => {
            panic!("set-model must be refused: exit={exit:?} stdout={stdout:?} stderr={stderr:?}")
        }
        Err(error) => assert!(
            error
                .message
                .contains("takes no effort choice in this mode"),
            "{}",
            error.message
        ),
    }
}

#[test]
fn brk_effortless_row_without_effort_stores_no_silent_level() {
    // The repair of the refusal above says "run without --effort", so
    // running without --effort must not store (and launch) a level the
    // row does not offer. FAILS: stores "high".
    let h = setup();
    let data_dir = h.data_dir().to_str().unwrap().to_owned();
    run_ok(&words(&[
        "agent",
        "set-model",
        AGY_W,
        "--model",
        "quiet-row",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data_dir,
    ]));
    assert_eq!(
        stored_effort(&h),
        None,
        "an effortless row stores no silently filled level"
    );
}
