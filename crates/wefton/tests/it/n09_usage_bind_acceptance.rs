//! ACCEPTANCE:
//!
//! Gap A9: on Windows `usage report` / `usage alerts` never reached the
//! production path (every non-`status` word was refused as invalid input by
//! the status-only Windows handler). Each test enters through the installed
//! dispatch on every platform and requires the subcommand to run the same
//! shared `usage_command` production path Linux serves.
//!
//! RED (rule 1a): point the installed `usage` Windows handler back at the
//! status-only `usage_status::run` (the `windows:` line of
//! `commands/usage.rs::entry`) and the report, alerts and group-by tests go
//! red with `UsageError` (`usage: wefton usage status ...`) instead of
//! reaching the shared path; the status test goes red with
//! `unknown flag: --zone` instead of the zone-aware refusal.

use std::io::Write;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

const PROJECT: &str = "project_9123456789abcdef0123456789abcdef";
const ACTOR: &str = "human:n09-bind";

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|word| (*word).to_owned()).collect()
}

fn backup_owner(
    argv: &[String],
    _: &GlobalContext,
    out: &mut dyn Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "backup owner called with {argv:?}").expect("write");
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn task_owner(
    argv: &[String],
    _: &GlobalContext,
    out: &mut dyn Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "task owner called with {argv:?}").expect("write");
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn version_handler(
    _: &[String],
    _: &GlobalContext,
    out: &mut dyn Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(out, "version owner").expect("write");
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn context_for(data_dir: &std::path::Path) -> GlobalContext {
    GlobalContext {
        data_dir: data_dir.to_path_buf(),
        data_source: "n09-bind".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.into(),
    }
}

fn seed_project(context: &GlobalContext) {
    use wefton_state_ports::store::InsertRecord;
    let factories = wefton::n01_service_factories();
    let set = match wefton_cli::compose::compose(&factories, context, None) {
        Ok(set) => set,
        Err(failure) => panic!(
            "production compose for seeding: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    let state = set
        .state_inputs()
        .expect("production state inputs")
        .state
        .clone();
    if state
        .store()
        .get("projects", PROJECT)
        .expect("seed read")
        .is_none()
    {
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "name".into(),
            JsonValue::String(format!("n09-usage-bind-{PROJECT}")),
        );
        fields.insert(
            "createdAt".into(),
            JsonValue::String("2026-01-01T00:00:00.000Z".into()),
        );
        // No background runner: a CLI child that queues work must not start
        // a detached runner that outlives the test's temp dir.
        fields.insert(
            "policy".into(),
            JsonValue::Object(
                [(
                    "limits".into(),
                    JsonValue::Object(
                        [(
                            "runner".into(),
                            JsonValue::Object(
                                [("auto_start".into(), JsonValue::Bool(false))].into(),
                            ),
                        )]
                        .into(),
                    ),
                )]
                .into(),
            ),
        );
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields,
                },
            )
            .expect("seed project insert");
    }
}

/// The installed `usage` handler itself (the same function the dispatch
/// routes `usage ...` to), for asserting the full error value.
fn usage_handler() -> wefton_cli::command_registry::OutputHandler {
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    *handlers
        .iter()
        .find(|(name, _)| *name == "usage")
        .map(|(_, handler)| handler)
        .expect("installed usage handler")
}

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        other => panic!("error carries no string reason: {other:?} ({error:?})"),
    }
}

#[test]
fn n09_usage_report_binds_to_the_shared_production_path() {
    let dir = tempfile::tempdir().expect("scratch temp dir");
    let context = context_for(dir.path());
    seed_project(&context);
    let argv = words(&["usage", "report", "--project", PROJECT, "--actor", ACTOR]);
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context,
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    let exit = match outcome {
        Ok(exit) => exit,
        Err(failure) => panic!(
            "the shared report path must run, got {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    };
    assert_eq!(
        exit,
        wefton_cli::cli_output::ExitCode::Success,
        "a turn-free seeded project reports complete"
    );
    let text = String::from_utf8(stdout).expect("report output is UTF-8");
    assert!(
        text.contains("usage report complete, exit 0 (reason: usage_report_complete)"),
        "the English summary is present: {text}"
    );
    assert!(
        text.contains("用量報告完整"),
        "the zh-TW summary is present: {text}"
    );
    assert!(
        stderr.is_empty(),
        "a complete report writes no diagnostics: {}",
        String::from_utf8_lossy(&stderr)
    );
}

#[test]
fn n09_usage_alerts_binds_to_the_shared_production_path() {
    let dir = tempfile::tempdir().expect("scratch temp dir");
    let context = context_for(dir.path());
    let argv = words(&["usage", "alerts", "--project", PROJECT, "--actor", ACTOR]);
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context,
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    match outcome {
        Ok(exit) => assert_eq!(exit, wefton_cli::cli_output::ExitCode::Success),
        Err(failure) => panic!(
            "alerts run the shared production path: {} ({:?})",
            failure.cause.message, failure.cause.code
        ),
    }
    assert!(stderr.is_empty(), "alerts write no stderr diagnostics");
    let text = String::from_utf8(stdout).expect("alerts text is UTF-8");
    assert!(
        text.contains("no usage alerts / 沒有用量警示"),
        "empty holds print the bilingual empty line: {text}"
    );
}

#[test]
fn n09_usage_report_argument_mistake_is_bilingual_with_a_stable_reason() {
    let dir = tempfile::tempdir().expect("scratch temp dir");
    let context = context_for(dir.path());
    let argv = words(&[
        "usage",
        "report",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--group-by",
        "bogus",
    ]);
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(
        outcome.map_err(|failure| failure.cause.message),
        Ok(wefton_cli::cli_output::ExitCode::UsageError),
        "the installed dispatch refuses the bad flag"
    );
    let rendered = String::from_utf8(stderr).expect("diagnostic is UTF-8");
    assert!(
        rendered.contains("usage report --group-by must be project|"),
        "the English text is present: {rendered}"
    );
    assert!(
        rendered.contains("須為"),
        "the zh-TW text is present: {rendered}"
    );
    let mut direct_out = Vec::new();
    let direct = usage_handler()(&argv, &context, &mut direct_out);
    let error = match direct {
        Ok(exit) => panic!("the shared path must refuse the bad flag, got {exit:?}"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "usage_error");
}

#[test]
fn n09_usage_status_keeps_the_zone_aware_handler() {
    // Both entry paths validate the explicit zone before opening a project.
    let dir = tempfile::tempdir().expect("scratch temp dir");
    let context = context_for(dir.path());
    let argv = words(&[
        "usage",
        "status",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
        "--zone",
        "bogus",
    ]);
    let handlers = wefton::installed_command_handlers(backup_owner, task_owner);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context.clone(),
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(
        outcome.map_err(|failure| failure.cause.message),
        Ok(wefton_cli::cli_output::ExitCode::UsageError),
        "the installed dispatch refuses the bad zone"
    );
    let rendered = String::from_utf8(stderr).expect("diagnostic is UTF-8");
    assert!(
        rendered.contains("unknown zone: use UTC"),
        "status keeps its zone-aware handler: {rendered}"
    );
    assert!(
        rendered.contains("未知時區"),
        "the zh-TW text is present: {rendered}"
    );
    let mut direct_out = Vec::new();
    let direct = usage_handler()(&argv, &context, &mut direct_out);
    let error = match direct {
        Ok(exit) => panic!("the zone-aware path must refuse the bad zone, got {exit:?}"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("unknown zone: use UTC"));
    assert!(direct_out.is_empty());
    assert_eq!(reason_of(&error), "usage_error");
}
