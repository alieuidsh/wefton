//! ACCEPTANCE: every printed model or effort command works.
//!
//! Every refusal about a model or a level prints a command; running it
//! through the installed program repairs the seat, and the seat starts
//! afterwards. Each case takes a real refusal — turn-shaped, ask,
//! spawn or set-model — runs its printed `Repair:` command with the
//! actor placeholder filled in, and judges the seat with the one start
//! decider afterwards, against the same stand-in list.
#![cfg(target_os = "linux")]

use crate::harness;
use std::collections::BTreeMap;
use wefton_contracts::launch_answer::{CatalogRow, MachineFacts, StartAnswer, StartQuery};
use wefton_foundation::core_error::JsonValue;

const PROJECT: &str = "project_f0000000000000000000000000000001";
const ACTOR: &str = "human:repairworks";
const SEAT: &str = "agent_f0000000000000000000000000000001";

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|word| word.to_string()).collect()
}

fn version_handler(
    _: &[String],
    _: &wefton_feature_ports::commands::GlobalContext,
    _out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

type CliResult = Result<
    (wefton_cli::cli_output::ExitCode, String, String),
    wefton_foundation::core_error::WeftonError,
>;

fn run_cli(argv: &[String]) -> CliResult {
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

/// argv splitting that honours the repairs' double quotes.
fn split_argv(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for byte in command.bytes() {
        match byte {
            b'"' => quoted = !quoted,
            b' ' | b'\t' if !quoted => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(byte as char),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn setup() -> harness::Prod {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    h
}

/// The stand-in for the vendor list: rows as sync writes them (short
/// cli), no timestamps, so the list reads fresh, never old.
fn seed_catalog(h: &harness::Prod, rows: &[(&str, &str, Option<&str>, &[&str])]) {
    let text = |value: &str| JsonValue::String(value.into());
    let catalog = JsonValue::Array(
        rows.iter()
            .map(|(model, cli, cli_id, efforts)| {
                JsonValue::Object(BTreeMap::from([
                    ("model".into(), text(model)),
                    ("cli".into(), text(cli)),
                    ("cliId".into(), cli_id.map(text).unwrap_or(JsonValue::Null)),
                    (
                        "efforts".into(),
                        JsonValue::Array(efforts.iter().map(|level| text(level)).collect()),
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
                // As sync writes it: the strict readers need a revision,
                // and the cell map decodes tolerantly when empty.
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
}

fn seed_agent(
    h: &harness::Prod,
    id: &str,
    runtime: &str,
    model: Option<&str>,
    effort: Option<&str>,
) {
    let text = |value: &str| JsonValue::String(value.into());
    let optional = |value: Option<&str>| value.map(text).unwrap_or(JsonValue::Null);
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: id.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(PROJECT)),
                    ("role".into(), text("worker")),
                    ("runtimePluginId".into(), text(runtime)),
                    ("status".into(), text("IDLE")),
                    ("createdAt".into(), text("2024-01-01T00:00:00.000Z")),
                    ("modelId".into(), optional(model)),
                    ("effort".into(), optional(effort)),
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
}

/// The printed command of a refusal: between `Repair: ` and the
/// bilingual suffix.
fn extract_repair(message: &str) -> String {
    let (_, rest) = message
        .split_once("Repair: ")
        .unwrap_or_else(|| panic!("a repair is printed: {message}"));
    rest.split(" / ")
        .next()
        .expect("repair ends at the suffix")
        .to_owned()
}

/// Run a printed repair through the installed program: the actor
/// placeholder filled in, project and data dir appended. Returns the
/// answer lines.
fn run_repair(h: &harness::Prod, repair: &str) -> Vec<serde_json::Value> {
    assert!(
        repair.starts_with("wefton agent set-model "),
        "repairs are set-model commands: {repair}"
    );
    let runnable = repair
        .split_once(" --project ")
        .or_else(|| repair.split_once(" --actor "))
        .map(|(head, _)| head)
        .unwrap_or(repair);
    let mut argv: Vec<String> = split_argv(runnable).into_iter().skip(1).collect();
    argv.extend(words(&[
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &h.data_dir().to_string_lossy(),
    ]));
    run_ok(&argv)
        .lines()
        .map(|line| serde_json::from_str(line).expect("each answer line is JSON"))
        .collect()
}

fn read_seat(h: &harness::Prod, id: &str) -> (Option<String>, Option<String>) {
    let row = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .get("agents", id)
        .expect("read seat")
        .expect("seat exists");
    let text = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    (text("modelId"), text("effort"))
}

/// The seat starts afterwards: the one start decider launches the
/// seat's stored choice against the stand-in list.
fn assert_launches(
    rows: &[(&str, &str, Option<&str>, &[&str])],
    runtime: &str,
    model: Option<&str>,
    effort: Option<&str>,
) {
    let catalog: Vec<CatalogRow> = rows
        .iter()
        .map(|(model, cli, cli_id, efforts)| CatalogRow {
            model: model.to_string(),
            cli_id: cli_id.map(str::to_owned),
            efforts: efforts.iter().map(|level| level.to_string()).collect(),
            namespace: cli.to_string(),
        })
        .collect();
    let query = StartQuery {
        runtime,
        role: "worker",
        os: "linux",
        model,
        effort,
        network: None,
        machine: MachineFacts::default(),
        catalog: &catalog,
        acp: wefton_contracts::acp_live_facts::acp_input_for(
            "linux", runtime, None, &catalog, model,
        ),
        agent: Some(SEAT),
    };
    assert!(
        matches!(
            wefton_contracts::launch_answer::answer(&query),
            StartAnswer::Launch(_)
        ),
        "the seat starts afterwards: {runtime} {model:?} {effort:?}"
    );
}

/// The turn's answer for a seat: the same fields the turn-start check
/// judges, through the one decider.
fn turn_answer(
    rows: &[(&str, &str, Option<&str>, &[&str])],
    runtime: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> StartAnswer {
    let catalog: Vec<CatalogRow> = rows
        .iter()
        .map(|(model, cli, cli_id, efforts)| CatalogRow {
            model: model.to_string(),
            cli_id: cli_id.map(str::to_owned),
            efforts: efforts.iter().map(|level| level.to_string()).collect(),
            namespace: cli.to_string(),
        })
        .collect();
    let query = StartQuery {
        runtime,
        role: "worker",
        os: "linux",
        model,
        effort,
        network: None,
        machine: MachineFacts::default(),
        catalog: &catalog,
        acp: wefton_contracts::acp_live_facts::acp_input_for(
            "linux", runtime, None, &catalog, model,
        ),
        agent: Some(SEAT),
    };
    wefton_contracts::launch_answer::answer(&query)
}

/// The turn's refusal for a seat: the same fields the turn-start check
/// judges, through the one decider.
fn turn_refusal(
    rows: &[(&str, &str, Option<&str>, &[&str])],
    runtime: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> (String, String) {
    match turn_answer(rows, runtime, model, effort) {
        StartAnswer::Refused(refusal) => {
            let repair = refusal.repair.expect("the refusal prints a repair");
            (refusal.message, repair)
        }
        StartAnswer::Launch(_) => panic!("the turn refuses: {runtime} {model:?} {effort:?}"),
    }
}

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        other => panic!("a reason is carried: {other:?} in {error:?}"),
    }
}

/// Rows with levels, as sync writes them: the first row offers only
/// `low`, the second `low` and `high`.
fn leveled(cli: &str) -> Vec<(&str, &str, Option<&str>, &[&str])> {
    vec![
        ("plain-mini", cli, Some("plain-mini"), &["low"]),
        ("big-two", cli, Some("big-two"), &["low", "high"]),
    ]
}

#[test]
fn turn_repairs_run_and_the_seat_starts() {
    struct Case {
        runtime: &'static str,
        cli: &'static str,
        seat_model: &'static str,
        seat_effort: &'static str,
        /// (cleared level, offers substring) when the stored level goes.
        cleared: Option<(&'static str, &'static str)>,
    }
    let cases = [
        // The reviewer's case: the stored level is not offered by the
        // suggested row, so it is cleared in the same write.
        Case {
            runtime: "github.copilot",
            cli: "copilot",
            seat_model: "big-one",
            seat_effort: "high",
            cleared: Some(("high", "plain-mini offers: low")),
        },
        // A stored level the suggested row offers stays, silently.
        Case {
            runtime: "openai.codex",
            cli: "codex",
            seat_model: "big-one",
            seat_effort: "low",
            cleared: None,
        },
        // Native rows rule their own levels; the launch needs a
        // level, so this repair carries one and nothing clears.
        Case {
            runtime: "openai.codex",
            cli: "codex",
            seat_model: "big-one",
            seat_effort: "high",
            cleared: None,
        },
    ];
    for case in cases {
        let rows = leveled(case.cli);
        let h = setup();
        seed_catalog(&h, &rows);
        seed_agent(
            &h,
            SEAT,
            case.runtime,
            Some(case.seat_model),
            Some(case.seat_effort),
        );
        let (message, repair) = turn_refusal(
            &rows,
            case.runtime,
            Some(case.seat_model),
            Some(case.seat_effort),
        );
        assert!(
            message.contains("is gone from"),
            "the gone sentence: {message}"
        );
        let lines = run_repair(&h, &repair);
        match case.cleared {
            Some((old, offers)) => {
                assert_eq!(lines.len(), 2, "the answer names the clear: {lines:?}");
                assert_eq!(lines[1]["reason"], "stored_effort_cleared");
                let english = lines[1]["messageEn"].as_str().expect("english message");
                assert!(
                    english.contains(&format!("level {old} is not offered by"))
                        && english.contains("and was cleared")
                        && english.contains(offers),
                    "one sentence names the level, the model and its offers: {english}"
                );
                // The printed choose command works as printed too.
                if let Some(choose) = english.split('`').nth(1) {
                    let mut argv: Vec<String> = split_argv(choose).into_iter().skip(1).collect();
                    argv.extend(words(&["--data-dir", &h.data_dir().to_string_lossy()]));
                    run_ok(&argv);
                }
            }
            None => assert_eq!(lines.len(), 1, "nothing clears: {lines:?}"),
        }
        let (model, effort) = read_seat(&h, SEAT);
        assert_launches(&rows, case.runtime, model.as_deref(), effort.as_deref());
    }
}

#[test]
fn turn_repair_clears_for_a_runtime_without_levels() {
    // Rows that offer no level at all: the repair still runs, the
    // stored level is cleared, and the sentence says there is no
    // choice to make.
    let rows: Vec<(&str, &str, Option<&str>, &[&str])> = vec![
        ("listed-a", "pi", Some("listed-a"), &[]),
        ("listed-b", "pi", Some("listed-b"), &[]),
    ];
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "pi.pi", Some("gone-pi"), Some("high"));
    let (message, repair) = turn_refusal(&rows, "pi.pi", Some("gone-pi"), Some("high"));
    assert!(
        message.contains("is gone from"),
        "the gone sentence: {message}"
    );
    let lines = run_repair(&h, &repair);
    assert_eq!(lines.len(), 2, "the answer names the clear: {lines:?}");
    assert_eq!(lines[1]["reason"], "stored_effort_cleared");
    let english = lines[1]["messageEn"].as_str().expect("english message");
    assert!(
        english.contains("level high is not offered by listed-a and was cleared")
            && english.contains("listed-a offers no effort choice"),
        "the effortless sentence: {english}"
    );
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("listed-a"));
    assert_eq!(effort, None);
    assert_launches(&rows, "pi.pi", model.as_deref(), effort.as_deref());
}

#[test]
fn blank_model_repair_runs_and_the_seat_starts() {
    // No entry forwards a blank model (spawn rejects it up front, ask
    // keeps it as its own choice): the builder is covered directly,
    // and its command runs through the installed program all the same.
    let rows = leveled("copilot");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "github.copilot", Some("big-two"), Some("low"));
    let (_, repair) = turn_refusal(&rows, "github.copilot", Some(""), None);
    assert!(
        repair.contains("--model plain-mini"),
        "the repair suggests the first row: {repair}"
    );
    let lines = run_repair(&h, &repair);
    assert_eq!(lines.len(), 1, "the offered level stays: {lines:?}");
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("plain-mini"));
    assert_eq!(effort.as_deref(), Some("low"));
    assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
}

#[test]
fn manifest_refusal_repair_runs_and_the_seat_starts() {
    // The manifest facts behind this refusal are crafted: no entry
    // reaches it without a matching admitted manifest. The command
    // still runs through the installed program, and the seat is judged
    // with the live facts afterwards.
    use wefton_contracts::launch_answer::{AcpFacts, AcpInput};
    let rows = leveled("copilot");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "github.copilot", Some("big-two"), Some("low"));
    let catalog: Vec<CatalogRow> = rows
        .iter()
        .map(|(model, cli, cli_id, efforts)| CatalogRow {
            model: model.to_string(),
            cli_id: cli_id.map(str::to_owned),
            efforts: efforts.iter().map(|level| level.to_string()).collect(),
            namespace: cli.to_string(),
        })
        .collect();
    let query = StartQuery {
        runtime: "github.copilot",
        role: "worker",
        os: "linux",
        model: Some("big-two"),
        effort: None,
        network: None,
        machine: MachineFacts::default(),
        catalog: &catalog,
        acp: AcpInput::Facts(AcpFacts {
            offered_efforts: vec!["low".to_owned()],
            static_models: None,
            models_none: true,
            model_required: false,
            effort_required: false,
            probe_lists_levels: false,
        }),
        agent: Some(SEAT),
    };
    let StartAnswer::Refused(refusal) = wefton_contracts::launch_answer::answer(&query) else {
        panic!("the manifest refuses the model");
    };
    assert_eq!(refusal.reason, "runtime_model_id_unconfirmed");
    let repair = refusal.repair.expect("the refusal prints a repair");
    let lines = run_repair(&h, &repair);
    assert_eq!(lines.len(), 1, "the offered level stays: {lines:?}");
    let (model, effort) = read_seat(&h, SEAT);
    assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
}

#[test]
fn ask_effort_refusal_repair_runs_and_the_seat_starts() {
    // The seat stores a level the row does not offer: the ask refuses
    // with the repair, and running it starts the seat. (A `--effort`
    // written to set-model on Linux is judged by the handler's own
    // manifest pre-check first, which prints no repair; the row-ruled
    // refusal-as-today is pinned below.)
    let rows = leveled("copilot");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "github.copilot", Some("big-two"), Some("ultra"));
    let data = h.data_dir().to_string_lossy().into_owned();
    let error = run_cli(&words(&[
        "agent",
        "ask",
        "--agent",
        SEAT,
        "--task",
        "task_1",
        "--task-text",
        "Check the task",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]))
    .expect_err("an unoffered stored level refuses the ask");
    assert_eq!(reason_of(&error), "effort_not_supported");
    let repair = extract_repair(&error.message);
    assert!(
        repair.contains("--effort low") && !repair.contains("--model "),
        "only the effort is replayed: {repair}"
    );
    run_repair(&h, &repair);
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("big-two"));
    assert_eq!(effort.as_deref(), Some("low"));
    assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
}

#[test]
fn set_model_without_effort_clears_an_unoffered_stored_level() {
    // Native rows rule their own levels: a model-only command clears a
    // stored level the new row does not offer, and keeps one it offers.
    // (The turn repair for this runtime carries a level itself, so the
    // clear is driven directly here.)
    let rows = leveled("codex");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "openai.codex", Some("big-two"), Some("high"));
    let data = h.data_dir().to_string_lossy().into_owned();
    let stdout = run_ok(&words(&[
        "agent",
        "set-model",
        SEAT,
        "--model",
        "plain-mini",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]));
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("each answer line is JSON"))
        .collect();
    assert_eq!(lines.len(), 2, "the answer names the clear: {lines:?}");
    assert_eq!(lines[1]["reason"], "stored_effort_cleared");
    let english = lines[1]["messageEn"].as_str().expect("english message");
    assert!(
        english.contains("level high is not offered by plain-mini and was cleared")
            && english.contains("plain-mini offers: low"),
        "one sentence names the level, the model and its offers: {english}"
    );
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("plain-mini"));
    assert_eq!(effort, None);
    assert_launches(&rows, "openai.codex", model.as_deref(), effort.as_deref());
}

#[test]
fn set_model_refuses_a_named_effort_the_row_does_not_offer() {
    // Row-ruled rows refuse the named level with spawn's wording, as
    // today: no command, nothing written.
    let rows = leveled("codex");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "openai.codex", Some("big-two"), Some("low"));
    let data = h.data_dir().to_string_lossy().into_owned();
    let error = run_cli(&words(&[
        "agent",
        "set-model",
        SEAT,
        "--model",
        "plain-mini",
        "--effort",
        "high",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]))
    .expect_err("an unoffered named level refuses");
    assert_eq!(reason_of(&error), "effort_not_in_model");
    assert!(
        !error.message.contains("Repair: "),
        "refused as today, with no command: {}",
        error.message
    );
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("big-two"));
    assert_eq!(effort.as_deref(), Some("low"));
}

#[test]
fn set_model_effort_on_a_gone_model_sets_both() {
    // `--effort` on a seat whose model is gone answers with the
    // sentence about the gone model, and one command that sets both.
    // Native rows rule their own levels, so the command pins exactly.
    for (asked, picked) in [("low", "low"), ("ultra", "low")] {
        let rows = leveled("codex");
        let h = setup();
        seed_catalog(&h, &rows);
        seed_agent(&h, SEAT, "openai.codex", Some("big-one"), Some("high"));
        let data = h.data_dir().to_string_lossy().into_owned();
        let error = run_cli(&words(&[
            "agent",
            "set-model",
            SEAT,
            "--effort",
            asked,
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
            "--data-dir",
            &data,
        ]))
        .expect_err("a gone model refuses");
        assert_eq!(reason_of(&error), "model_unknown");
        assert!(
            error.message.contains("is gone from"),
            "the sentence names the gone model: {}",
            error.message
        );
        let repair = extract_repair(&error.message);
        assert_eq!(
            repair,
            format!(
                "wefton agent set-model {SEAT} --model plain-mini --effort {picked} --actor 'agent:<leader>|human:<name>'"
            ),
            "one command sets both"
        );
        run_repair(&h, &repair);
        let (model, effort) = read_seat(&h, SEAT);
        assert_eq!(model.as_deref(), Some("plain-mini"));
        assert_eq!(effort.as_deref(), Some(picked));
        assert_launches(&rows, "openai.codex", model.as_deref(), effort.as_deref());
    }
}

#[test]
fn set_model_effort_on_a_gone_model_sets_both_for_manifest_levels() {
    // The same, where the manifest narrows the levels: the command
    // sets a level the launch takes, whatever it is.
    let rows = leveled("copilot");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "github.copilot", Some("big-one"), Some("high"));
    let data = h.data_dir().to_string_lossy().into_owned();
    let error = run_cli(&words(&[
        "agent",
        "set-model",
        SEAT,
        "--effort",
        "low",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]))
    .expect_err("a gone model refuses");
    assert_eq!(reason_of(&error), "model_unknown");
    assert!(
        error.message.contains("is gone from"),
        "the sentence names the gone model: {}",
        error.message
    );
    let repair = extract_repair(&error.message);
    assert!(
        repair.contains("--model plain-mini"),
        "one command sets both: {repair}"
    );
    run_repair(&h, &repair);
    let (model, effort) = read_seat(&h, SEAT);
    assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
}

#[test]
fn set_model_effort_without_a_model_is_repaired_by_the_first_row() {
    // A seat with no model at all that is given an effort: the refusal
    // names the first row, and running it starts the seat.
    let rows: Vec<(&str, &str, Option<&str>, &[&str])> = vec![
        ("listed-a", "pi", Some("listed-a"), &[]),
        ("listed-b", "pi", Some("listed-b"), &[]),
    ];
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "pi.pi", None, None);
    let data = h.data_dir().to_string_lossy().into_owned();
    let error = run_cli(&words(&[
        "agent",
        "set-model",
        SEAT,
        "--effort",
        "high",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]))
    .expect_err("an effort without a model refuses");
    assert_eq!(reason_of(&error), "effort_not_in_model");
    let repair = extract_repair(&error.message);
    assert!(
        repair.contains("--model listed-a") && !repair.contains("--effort "),
        "the repair names the first row: {repair}"
    );
    run_repair(&h, &repair);
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("listed-a"));
    assert_launches(&rows, "pi.pi", model.as_deref(), effort.as_deref());
}

#[test]
fn ask_hold_repair_keeps_the_effort_and_queues_the_request() {
    use wefton_feature_ports::messages::MessageService;
    let h = setup();
    let rows = leveled("copilot");
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "github.copilot", Some("big-one"), Some("high"));
    let sender = "agent_f0000000000000000000000000000002";
    seed_agent(&h, sender, "github.copilot", Some("big-two"), Some("high"));
    let task = h
        .handles()
        .create_task(
            PROJECT,
            ACTOR,
            "Check the task",
            &["A reply is recorded".into()],
            &[],
            None,
        )
        .unwrap();
    let JsonValue::Object(fields) = task else {
        panic!("task record")
    };
    let JsonValue::String(task) = &fields["id"] else {
        panic!("task id")
    };
    let data = h.data_dir().to_string_lossy().into_owned();
    let stdout = run_ok(&words(&[
        "agent",
        "ask",
        "--agent",
        SEAT,
        "--task",
        task,
        "--task-text",
        "Check the task",
        "--from",
        sender,
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]));
    let receipt: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    let hold = receipt["modelHold"]
        .as_str()
        .expect("ask answers with a hold");
    let repair = hold.split('`').nth(1).expect("repair command");
    assert!(repair.contains("--model big-two --effort high"), "{repair}");
    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    let messages = |expected: &str| {
        store
            .list("messages", &|row| {
                row.fields.get("to") == Some(&JsonValue::String(SEAT.into()))
                    && row.fields.get("delivery_state") == Some(&JsonValue::String(expected.into()))
            })
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    };
    let queued = messages("QUEUED");
    assert_eq!(queued.len(), 1);
    run_repair(&h, repair);
    assert_eq!(messages("QUEUED"), queued);
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("big-two"));
    assert_eq!(effort.as_deref(), Some("high"));
    assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
}

#[test]
fn ask_refusal_repair_runs_and_the_seat_starts() {
    // A real ask refusal, through the installed program: the seat's
    // gone model refuses before anything runs, and the printed repair
    // starts the seat.
    let rows = leveled("copilot");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "github.copilot", Some("big-one"), Some("high"));
    let data = h.data_dir().to_string_lossy().into_owned();
    let error = run_cli(&words(&[
        "agent",
        "ask",
        "--agent",
        SEAT,
        "--model",
        "big-one",
        "--task",
        "task_1",
        "--task-text",
        "Check the task",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]))
    .expect_err("the ask refuses on the gone model");
    assert_eq!(reason_of(&error), "model_unknown");
    assert!(
        error.message.contains("is gone from"),
        "the ask names the gone model: {}",
        error.message
    );
    let lines = run_repair(&h, &extract_repair(&error.message));
    assert_eq!(lines.len(), 2, "the answer names the clear: {lines:?}");
    assert_eq!(lines[1]["reason"], "stored_effort_cleared");
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("plain-mini"));
    assert_eq!(effort, None);
    assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
}

#[test]
fn stored_model_the_catalog_never_recorded_says_gone() {
    // The seat's own record was accepted when the seat was hired: a
    // stored model the catalog never recorded is gone when the live
    // list does not offer it, not unknown — even when asked again by
    // name. The printed repair still runs and the seat starts.
    let rows = leveled("copilot");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(
        &h,
        SEAT,
        "github.copilot",
        Some("never-recorded-model"),
        Some("high"),
    );
    let data = h.data_dir().to_string_lossy().into_owned();
    let error = run_cli(&words(&[
        "agent",
        "ask",
        "--agent",
        SEAT,
        "--model",
        "never-recorded-model",
        "--task",
        "task_1",
        "--task-text",
        "Check the task",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]))
    .expect_err("the ask refuses on the stored model");
    assert_eq!(reason_of(&error), "model_unknown");
    assert!(
        error.message.contains("is gone from"),
        "the ask names the gone stored model: {}",
        error.message
    );
    assert!(
        !error.message.contains("is unknown; check the spelling"),
        "a stored model is never a typo: {}",
        error.message
    );
    let lines = run_repair(&h, &extract_repair(&error.message));
    assert_eq!(lines.len(), 2, "the answer names the clear: {lines:?}");
    assert_eq!(lines[1]["reason"], "stored_effort_cleared");
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("plain-mini"));
    assert_eq!(effort, None);
    assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
}

#[test]
fn ask_with_a_fresh_typo_says_unknown() {
    // A name typed now that the seat does not hold and no catalog ever
    // recorded is unknown (a typo), not gone. The printed repair still
    // runs and the seat starts.
    let rows = leveled("copilot");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "github.copilot", Some("big-two"), Some("low"));
    let data = h.data_dir().to_string_lossy().into_owned();
    let error = run_cli(&words(&[
        "agent",
        "ask",
        "--agent",
        SEAT,
        "--model",
        "big-tpyo",
        "--task",
        "task_1",
        "--task-text",
        "Check the task",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]))
    .expect_err("the ask refuses on the typo");
    assert_eq!(reason_of(&error), "model_unknown");
    assert!(
        error.message.contains("is unknown; check the spelling"),
        "the ask names the typo: {}",
        error.message
    );
    assert!(
        !error.message.contains("is gone from"),
        "a fresh typo is never gone: {}",
        error.message
    );
    let lines = run_repair(&h, &extract_repair(&error.message));
    assert!(!lines.is_empty(), "the repair runs: {lines:?}");
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("plain-mini"));
    assert_eq!(effort.as_deref(), Some("low"));
    assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
}

#[test]
fn set_model_with_typed_typo_or_other_vendor_never_says_gone() {
    // A freshly typed `--model` on `agent set-model` (a typo, or another
    // vendor's model) must never say "is gone from", even when the seat
    // carries a stored effort or `--effort` is passed alongside `--model`.
    let mut rows = leveled("codex");
    rows.extend(leveled("copilot"));
    rows.push(("muse-spark-1.3", "muse", Some("muse-spark-1.3"), &["high"]));
    let cases = [
        ("openai.codex", Some("high"), "big-tpyo", None),
        ("openai.codex", None, "big-tpyo", Some("low")),
        ("openai.codex", Some("high"), "muse-spark-1.3", None),
        ("github.copilot", Some("low"), "big-tpyo", None),
    ];
    for (runtime, stored_effort, asked_model, flag_effort) in cases {
        let h = setup();
        seed_catalog(&h, &rows);
        seed_agent(&h, SEAT, runtime, Some("big-two"), stored_effort);
        let data = h.data_dir().to_string_lossy().into_owned();
        let mut args = vec![
            "agent",
            "set-model",
            SEAT,
            "--model",
            asked_model,
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
            "--data-dir",
            &data,
        ];
        if let Some(effort) = flag_effort {
            args.extend(["--effort", effort]);
        }
        let error = run_cli(&words(&args)).expect_err("typed unknown model refuses");
        assert_eq!(
            reason_of(&error),
            "model_not_in_catalog",
            "{runtime} {asked_model} {flag_effort:?}: {}",
            error.message
        );
        assert!(
            !error.message.contains("is gone from"),
            "freshly typed {asked_model} on {runtime} must not say gone: {}",
            error.message
        );
        assert!(
            error.message.contains("not in the") && error.message.contains("closest catalog id:"),
            "set-model keeps spawn's catalog wording for {asked_model} on {runtime}: {}",
            error.message
        );
        let (model, effort) = read_seat(&h, SEAT);
        assert_eq!(model.as_deref(), Some("big-two"));
        assert_eq!(effort.as_deref(), stored_effort);
    }
}

#[test]
fn grok_withdrawn_model_with_effort_says_gone_and_repairs_work_for_leader_and_person() {
    // A Grok model+effort name (`grok-4.7-medium` or `[reasoning_effort=medium]`)
    // whose base model was recorded in the catalog and withdrawn must say "is gone",
    // while a typo suffix, a never-offered base, or another vendor's name says
    // "unknown; check the spelling". Once withdrawn and brought back, it launches.
    // The printed repair command works for both the leader and a person without
    // extra flags beyond filling in the actor (and data-dir).
    let h = setup();
    seed_leader(&h);
    let rows: Vec<(&str, &str, Option<&str>, &[&str])> = vec![
        ("grok-5.0", "grok", Some("grok-5.0"), &["low", "medium"]),
        ("grok-4.7", "grok", Some("grok-4.7"), &["low", "medium"]),
        ("muse-spark-1.3", "muse", Some("muse-spark-1.3"), &["high"]),
    ];
    seed_catalog(&h, &rows);
    // Mark grok-4.7 withdrawn (`available: false`), as models sync writes it.
    h.state_inputs()
        .state
        .store()
        .update("model-policy", "policy", None, &mut |row| {
            let JsonValue::Array(catalog) = row.fields.get_mut("catalog").unwrap() else {
                panic!("missing catalog");
            };
            for entry in catalog.iter_mut() {
                if let JsonValue::Object(fields) = entry
                    && fields.get("model") == Some(&JsonValue::String("grok-4.7".into()))
                {
                    fields.insert("available".into(), JsonValue::Bool(false));
                }
            }
            Ok(None)
        })
        .unwrap();
    seed_agent(&h, SEAT, "xai.grok", Some("grok-5.0"), Some("low"));
    let data = h.data_dir().to_string_lossy().into_owned();
    let ask_model = |asked: &str| {
        run_cli(&words(&[
            "agent",
            "ask",
            "--agent",
            SEAT,
            "--model",
            asked,
            "--task",
            "task_1",
            "--task-text",
            "Check the task",
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
            "--data-dir",
            &data,
        ]))
        .expect_err("ask refuses")
    };
    let mut repair = String::new();
    for withdrawn in ["grok-4.7-medium", "grok-4.7[reasoning_effort=medium]"] {
        let error = ask_model(withdrawn);
        assert_eq!(reason_of(&error), "model_unknown");
        assert!(
            error.message.contains("is gone from the xai.grok list"),
            "withdrawn {withdrawn} must say gone: {}",
            error.message
        );
        assert!(
            !error.message.contains("is unknown; check the spelling"),
            "withdrawn {withdrawn} must not say unknown: {}",
            error.message
        );
        repair = extract_repair(&error.message);
    }
    // Typo effort suffix, never-offered base, and another vendor's name say unknown.
    for unknown in ["grok-4.7-tpyo", "grok-9.9-medium", "muse-spark-1.3"] {
        let error = ask_model(unknown);
        assert_eq!(reason_of(&error), "model_unknown");
        assert!(
            error.message.contains("is unknown; check the spelling"),
            "never-offered {unknown} must say unknown: {}",
            error.message
        );
        assert!(
            !error.message.contains("is gone from"),
            "never-offered {unknown} must not say gone: {}",
            error.message
        );
    }
    // The printed repair command works for BOTH the leader and a person
    // without adding `--project` (only substituting `--actor` and `--data-dir`).
    let leader_actor = format!("agent:{LEAD}");
    let runnable_head = repair
        .split_once(" --actor ")
        .map(|(head, _)| head)
        .expect("repair carries --actor");
    assert!(
        repair.contains("agent:<leader>|human:<name>"),
        "repair names both leader and person: {repair}"
    );
    for actor in [leader_actor.as_str(), ACTOR] {
        let mut argv: Vec<String> = split_argv(runnable_head).into_iter().skip(1).collect();
        argv.extend(words(&["--actor", actor, "--data-dir", &data]));
        run_ok(&argv);
    }
    let live_rows: Vec<(&str, &str, Option<&str>, &[&str])> =
        vec![("grok-5.0", "grok", Some("grok-5.0"), &["low", "medium"])];
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("grok-5.0-low"));
    assert_eq!(effort.as_deref(), Some("low"));
    assert_launches(&live_rows, "xai.grok", model.as_deref(), effort.as_deref());

    // When grok-4.7 comes back (available mark removed), grok-4.7-medium succeeds again.
    h.state_inputs()
        .state
        .store()
        .update("model-policy", "policy", None, &mut |row| {
            let JsonValue::Array(catalog) = row.fields.get_mut("catalog").unwrap() else {
                panic!("missing catalog");
            };
            for entry in catalog.iter_mut() {
                if let JsonValue::Object(fields) = entry
                    && fields.get("model") == Some(&JsonValue::String("grok-4.7".into()))
                {
                    fields.remove("available");
                }
            }
            Ok(None)
        })
        .unwrap();
    run_ok(&words(&[
        "agent",
        "set-model",
        SEAT,
        "--model",
        "grok-4.7-medium",
        "--actor",
        &leader_actor,
        "--data-dir",
        &data,
    ]));
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("grok-4.7-medium"));
    assert_launches(&rows, "xai.grok", model.as_deref(), effort.as_deref());
}

#[test]
fn missing_catalog_does_not_refuse_as_gone_or_unknown() {
    // Without any recorded catalog, a seat hired with a typo or asked by
    // name is not falsely refused as gone or unknown ("not checked").
    let h = setup();
    seed_agent(&h, SEAT, "openai.codex", Some("gpt-tpyo"), Some("high"));
    let data = h.data_dir().to_string_lossy().into_owned();
    assert!(matches!(
        turn_answer(&[], "openai.codex", Some("gpt-tpyo"), Some("high")),
        StartAnswer::Launch(ref launch) if launch.not_checked.is_some()
    ));
    run_ok(&words(&[
        "agent",
        "set-model",
        SEAT,
        "--model",
        "gpt-tpyo",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]));
}

#[test]
fn ask_refusal_for_an_unconfirmed_id_repairs_to_the_first_row() {
    // A program id the launch cannot speak (whitespace): the ask names
    // the first row, and running it starts the seat.
    let rows: Vec<(&str, &str, Option<&str>, &[&str])> = vec![
        ("plain-mini", "copilot", Some("plain-mini"), &["low"]),
        ("spaced label", "copilot", Some("spaced id"), &["low"]),
    ];
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "github.copilot", Some("spaced id"), Some("low"));
    let data = h.data_dir().to_string_lossy().into_owned();
    let error = run_cli(&words(&[
        "agent",
        "ask",
        "--agent",
        SEAT,
        "--model",
        "spaced id",
        "--task",
        "task_1",
        "--task-text",
        "Check the task",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]))
    .expect_err("the ask refuses on the unconfirmed id");
    assert_eq!(reason_of(&error), "runtime_model_id_unconfirmed");
    let lines = run_repair(&h, &extract_repair(&error.message));
    assert_eq!(lines.len(), 1, "the offered level stays: {lines:?}");
    let (model, effort) = read_seat(&h, SEAT);
    assert_eq!(model.as_deref(), Some("plain-mini"));
    assert_eq!(effort.as_deref(), Some("low"));
    assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
}

/// The launch-condition blockers of a spawn refusal: (condition, detail).
fn blocker_details(error: &wefton_foundation::core_error::WeftonError) -> Vec<(String, String)> {
    match error.details.get("blockers") {
        Some(JsonValue::Array(blockers)) => blockers
            .iter()
            .filter_map(|blocker| match blocker {
                JsonValue::Object(fields) => {
                    match (fields.get("condition"), fields.get("detail")) {
                        (Some(JsonValue::String(condition)), Some(JsonValue::String(detail))) => {
                            Some((condition.clone(), detail.clone()))
                        }
                        _ => None,
                    }
                }
                _ => None,
            })
            .collect(),
        other => panic!("a spawn refusal lists its blockers: {other:?} in {error:?}"),
    }
}

#[test]
fn spawn_refusals_name_values_that_start() {
    // Spawn prints no seat command (there is no seat yet): its
    // preflight names the model condition with spawn's wording, and
    // the values it names pass the model gate and start.
    let mut rows = leveled("copilot");
    rows.extend(leveled("codex"));
    let h = setup();
    seed_catalog(&h, &rows);
    // The preflight only probes the model once the runtime is READY;
    // reviewers start without a worktree.
    mark_ready(&h, "github.copilot", "copilot");
    mark_ready(&h, "openai.codex", "codex");
    let data = h.data_dir().to_string_lossy().into_owned();
    let spawn = |args: &[String]| run_cli(args);
    let base = |name: &str, runtime: &str| {
        words(&[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            name,
            "--task-title",
            "Catalog selection",
            "--role",
            "reviewer",
            "--runtime",
            runtime,
            "--actor",
            ACTOR,
            "--data-dir",
            &data,
        ])
    };
    // A gone model: the model condition fails with spawn's wording, and
    // no command is printed.
    let mut argv = base("gone-seat", "github.copilot");
    argv.extend(words(&["--model", "big-one"]));
    let error = spawn(&argv).expect_err("a gone model refuses the spawn");
    let blockers = blocker_details(&error);
    assert!(
        blockers
            .iter()
            .any(|(condition, detail)| condition == "model_and_effort"
                && detail.contains("not in the")),
        "the model condition names spawn's wording: {blockers:?}"
    );
    assert!(
        !error.message.contains("Repair: "),
        "spawn prints no seat command: {}",
        error.message
    );
    // The listed value passes the model gate: it spawns, or, without
    // admission, fails on the other conditions only.
    let mut argv = base("plain-seat", "github.copilot");
    argv.extend(words(&["--model", "plain-mini"]));
    match spawn(&argv) {
        Ok((exit, stdout, stderr)) => {
            assert_eq!(
                exit,
                wefton_cli::cli_output::ExitCode::Success,
                "{stdout:?} {stderr:?}"
            );
            let (model, effort) = named_seat(&h, "plain-seat");
            assert_launches(&rows, "github.copilot", model.as_deref(), effort.as_deref());
        }
        Err(error) => {
            let blockers = blocker_details(&error);
            assert!(
                blockers
                    .iter()
                    .all(|(condition, _)| condition != "model_and_effort"),
                "the model gate passes: {blockers:?}"
            );
        }
    }
    assert_launches(&rows, "github.copilot", Some("plain-mini"), None);
    // A level the row does not offer: the detail names the valid
    // levels (row-ruled rows use spawn's wording), and the valid level
    // passes the model gate.
    let mut argv = base("bad-level", "openai.codex");
    argv.extend(words(&["--model", "plain-mini", "--effort", "ultra"]));
    let error = spawn(&argv).expect_err("an unoffered level refuses the spawn");
    let blockers = blocker_details(&error);
    assert!(
        blockers
            .iter()
            .any(|(condition, detail)| condition == "model_and_effort" && detail.contains("low")),
        "the valid levels are named: {blockers:?}"
    );
    let mut argv = base("good-level", "openai.codex");
    argv.extend(words(&["--model", "plain-mini", "--effort", "low"]));
    match spawn(&argv) {
        Ok((exit, stdout, stderr)) => {
            assert_eq!(
                exit,
                wefton_cli::cli_output::ExitCode::Success,
                "{stdout:?} {stderr:?}"
            );
            let (model, effort) = named_seat(&h, "good-level");
            assert_launches(&rows, "openai.codex", model.as_deref(), effort.as_deref());
        }
        Err(error) => {
            let blockers = blocker_details(&error);
            assert!(
                blockers
                    .iter()
                    .all(|(condition, _)| condition != "model_and_effort"),
                "the model gate passes: {blockers:?}"
            );
        }
    }
    assert_launches(&rows, "openai.codex", Some("plain-mini"), Some("low"));
}

fn mark_ready(h: &harness::Prod, id: &str, cli: &str) {
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(h.data_dir()).unwrap();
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
            plugin_version: "1.10.0",
            binary_path: &format!("/opt/{cli}/{cli}"),
            digest: "new-digest",
            manifest: &manifest,
            actor: "human:test",
            tested_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            data_dir_identity: "",
            schema_hash: None,
            source_path: None,
            outside_sandbox: true,
        },
    )
    .unwrap();
}

/// One case of the class test: the setup must refuse with a seat
/// command; run it once through the installed program; the seat
/// starts afterwards, or the next answer names a different fault with
/// a different command. Returns the printed command and the seat.
fn check_case(
    runtime: &str,
    rows: &[(&str, &str, Option<&str>, &[&str])],
    model: Option<&str>,
    effort: Option<&str>,
    what: &str,
    must_launch: bool,
) -> (String, (Option<String>, Option<String>)) {
    let h = setup();
    seed_catalog(&h, rows);
    seed_agent(&h, SEAT, runtime, model, effort);
    let StartAnswer::Refused(first) = turn_answer(rows, runtime, model, effort) else {
        panic!("{runtime} {what} refuses: {model:?} {effort:?}");
    };
    let repair1 = first.repair.clone().expect("the refusal prints a repair");
    run_repair(&h, &repair1);
    let seat = read_seat(&h, SEAT);
    match turn_answer(rows, runtime, seat.0.as_deref(), seat.1.as_deref()) {
        StartAnswer::Launch(_) => {}
        StartAnswer::Refused(second) => {
            assert!(
                !must_launch,
                "{runtime} {what} starts after one run: {seat:?} still refuses {}",
                second.reason
            );
            assert_ne!(
                second.reason, first.reason,
                "{runtime} {what}: a second fault differs: {seat:?}",
            );
            assert_ne!(
                second.repair, first.repair,
                "{runtime} {what}: a second command differs: {seat:?}",
            );
        }
    }
    (repair1, seat)
}

/// THE CLASS TEST: for every runtime and every refusal about a model
/// or a level, running the printed command ONCE repairs the seat: the
/// seat starts afterwards, or the answer names a different fault with
/// a different command. Never the same one twice.
#[test]
fn every_printed_command_repairs_in_one_run() {
    const RUNTIMES: [(&str, &str); 6] = [
        ("openai.codex", "codex"),
        ("github.copilot", "copilot"),
        ("meta.muse", "muse"),
        ("google.agy", "agy"),
        ("xai.grok", "grok"),
        ("pi.pi", "pi"),
    ];
    for (runtime, cli) in RUNTIMES {
        // A gone model with a stored level.
        check_case(
            runtime,
            &leveled(cli),
            Some("big-one"),
            Some("high"),
            "gone model",
            true,
        );
        // An ambiguous model: the first row stays unambiguous so the
        // repair names a model that resolves.
        let ambiguous: Vec<(&str, &str, Option<&str>, &[&str])> = vec![
            ("plain-mini", cli, Some("plain-mini"), &["low"]),
            ("dup", cli, Some("dup"), &["low"]),
            ("dup", cli, Some("dup"), &["low"]),
        ];
        check_case(
            runtime,
            &ambiguous,
            Some("dup"),
            Some("low"),
            "ambiguous",
            true,
        );
        // A listed model without levels and a stored level: the
        // reviewer's case. Route default clears both, in one write.
        // Copilot never prints it: when the row names no level the
        // manifest levels rule, so an unoffered level replays the
        // first manifest level instead.
        let flat: Vec<(&str, &str, Option<&str>, &[&str])> =
            vec![("flat-a", cli, Some("flat-a"), &[])];
        if runtime == "github.copilot" {
            check_case(
                runtime,
                &flat,
                Some("flat-a"),
                Some("ultra"),
                "flat manifest level",
                true,
            );
        } else if runtime == "xai.grok" {
            // Its levels come from the probe alone: with none read yet the
            // printed command reads them, and the seat keeps its choice.
            let (_, repair) = turn_refusal(&flat, runtime, Some("flat-a"), Some("high"));
            assert!(
                repair.contains("maintenance --only models"),
                "{runtime} flat reads the levels first: {repair}"
            );
        } else {
            let (repair, seat) =
                check_case(runtime, &flat, Some("flat-a"), Some("high"), "flat", true);
            assert!(
                repair.contains("--route-default"),
                "{runtime} flat prints route-default: {repair}"
            );
            assert_eq!(seat, (None, None), "{runtime} flat clears both");
        }
        // A level with no model at all.
        check_case(
            runtime,
            &leveled(cli),
            None,
            Some("high"),
            "effort without model",
            true,
        );
        // A level the listed row does not offer.
        check_case(
            runtime,
            &leveled(cli),
            Some("big-two"),
            Some("ultra"),
            "unoffered level",
            true,
        );
    }
    // A program id the launch cannot speak: only the ACP launches
    // refuse it; native launches pass the id as written.
    for (runtime, cli) in [("github.copilot", "copilot"), ("xai.grok", "grok")] {
        let spaced: Vec<(&str, &str, Option<&str>, &[&str])> = vec![
            ("plain-mini", cli, Some("plain-mini"), &["low"]),
            ("spaced label", cli, Some("spaced id"), &["low"]),
        ];
        check_case(
            runtime,
            &spaced,
            Some("spaced id"),
            Some("low"),
            "unconfirmed id",
            true,
        );
    }
    // A named Codex model can start without a level. Codex chooses its effort.
    let flat: Vec<(&str, &str, Option<&str>, &[&str])> =
        vec![("flat-a", "codex", Some("flat-a"), &[])];
    let answer = turn_answer(&flat, "openai.codex", Some("flat-a"), None);
    assert!(
        matches!(&answer, StartAnswer::Launch(launch)
            if launch.model.as_deref() == Some("flat-a") && launch.effort.is_none()),
        "{answer:?}"
    );
}

const LEAD: &str = "agent_f0000000000000000000000000000002";

/// A live leader for the project: the lease holder `current_leader` answers.
fn seed_leader(h: &harness::Prod) {
    let text = |value: &str| JsonValue::String(value.into());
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
                    ("runtimePluginId".into(), text("openai.codex")),
                    ("status".into(), text("IDLE")),
                    ("name".into(), text("leader")),
                    ("createdAt".into(), text("2024-01-01T00:00:00.000Z")),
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
        .expect("seed leader insert");
    let state = h.state_inputs().state.clone();
    let leases =
        wefton_agents::lease_store::lease_store(state, std::time::Duration::from_secs(3600))
            .unwrap();
    wefton_agents::lease_store::acquire_lease(
        &leases,
        PROJECT,
        LEAD,
        "human:op",
        std::time::Duration::from_secs(3600),
        std::time::SystemTime::now(),
    )
    .unwrap();
}

fn leader_messages(h: &harness::Prod) -> Vec<wefton_state_ports::store::StoredRecord> {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store")
        .list("messages", &|_| true)
        .expect("list messages")
        .into_iter()
        .filter(|row| {
            matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == "model_effort_cleared"))
        })
        .collect()
}

fn last_set_model_audit(h: &harness::Prod) -> wefton_foundation::core_error::JsonValue {
    let state = h.state_inputs().state.clone();
    let tail = state.audit().read_tail(50, &mut |_| {}).unwrap();
    tail.into_iter()
        .rev()
        .find(|event| event.action == "agent.set_model")
        .expect("a set_model audit event")
        .data
        .clone()
}

#[test]
fn cleared_level_tells_the_leader_and_the_audit_names_all_three() {
    // Somebody else's change clears a level: the caller keeps its
    // sentence, the leader gets one message, and the audit event
    // names the old model, the new model and the level that went.
    let rows = leveled("codex");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "openai.codex", Some("big-two"), Some("high"));
    seed_leader(&h);
    let data = h.data_dir().to_string_lossy().into_owned();
    let stdout = run_ok(&words(&[
        "agent",
        "set-model",
        SEAT,
        "--model",
        "plain-mini",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]));
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("each answer line is JSON"))
        .collect();
    assert_eq!(lines.len(), 2, "the caller keeps its sentence: {lines:?}");
    assert_eq!(lines[1]["reason"], "stored_effort_cleared");
    let messages = leader_messages(&h);
    assert_eq!(messages.len(), 1, "the leader gets one message");
    let fields = &messages[0].fields;
    assert_eq!(
        fields.get("to"),
        Some(&JsonValue::String(LEAD.into())),
        "the message goes to the leader"
    );
    assert_eq!(
        fields.get("from"),
        Some(&JsonValue::String(ACTOR.into())),
        "the message names who changed it"
    );
    let body = match fields.get("body") {
        Some(JsonValue::Object(body)) => body,
        other => panic!("a body: {other:?}"),
    };
    let text = match body.get("text") {
        Some(JsonValue::String(text)) => text,
        other => panic!("a text: {other:?}"),
    };
    for named in [SEAT, "big-two", "plain-mini", "high"] {
        assert!(text.contains(named), "the message names {named}: {text}");
    }
    let audit = last_set_model_audit(&h);
    let audit = match &audit {
        JsonValue::Object(audit) => audit,
        other => panic!("audit data: {other:?}"),
    };
    assert_eq!(
        audit.get("oldModel"),
        Some(&JsonValue::String("big-two".into())),
        "the audit names the old model"
    );
    assert_eq!(
        audit.get("newModel"),
        Some(&JsonValue::String("plain-mini".into())),
        "the audit names the new model"
    );
    assert_eq!(
        audit.get("clearedEffort"),
        Some(&JsonValue::String("high".into())),
        "the audit names the level that went"
    );
}

#[test]
fn leaders_own_clear_sends_no_message_but_audits_all_three() {
    // The leader clears a level itself: no message (it made the
    // change), the caller keeps its sentence, the audit still names
    // the old model, the new model and the level that went.
    let rows = leveled("codex");
    let h = setup();
    seed_catalog(&h, &rows);
    seed_agent(&h, SEAT, "openai.codex", Some("big-two"), Some("high"));
    seed_leader(&h);
    let data = h.data_dir().to_string_lossy().into_owned();
    let leader_actor = format!("agent:{LEAD}");
    let stdout = run_ok(&words(&[
        "agent",
        "set-model",
        SEAT,
        "--model",
        "plain-mini",
        "--actor",
        &leader_actor,
        "--project",
        PROJECT,
        "--data-dir",
        &data,
    ]));
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("each answer line is JSON"))
        .collect();
    assert_eq!(lines.len(), 2, "the caller keeps its sentence: {lines:?}");
    assert_eq!(lines[1]["reason"], "stored_effort_cleared");
    assert!(
        leader_messages(&h).is_empty(),
        "the leader's own change sends no message"
    );
    let audit = last_set_model_audit(&h);
    let audit = match &audit {
        JsonValue::Object(audit) => audit,
        other => panic!("audit data: {other:?}"),
    };
    assert_eq!(
        audit.get("oldModel"),
        Some(&JsonValue::String("big-two".into()))
    );
    assert_eq!(
        audit.get("newModel"),
        Some(&JsonValue::String("plain-mini".into()))
    );
    assert_eq!(
        audit.get("clearedEffort"),
        Some(&JsonValue::String("high".into()))
    );
}

fn named_seat(h: &harness::Prod, name: &str) -> (Option<String>, Option<String>) {
    let store = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("production project store");
    let found = store
        .list("agents", &|row| {
            matches!(row.fields.get("name"), Some(JsonValue::String(value)) if value == name)
        })
        .expect("list seats");
    assert_eq!(found.len(), 1, "one seat named {name}");
    let text = |key: &str| match found[0].fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    (text("modelId"), text("effort"))
}
