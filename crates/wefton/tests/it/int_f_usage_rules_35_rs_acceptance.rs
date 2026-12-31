//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use wefton_cli::cli_output::ExitCode;
use wefton_cli::compose::CompositionFailure;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const ACTOR: &str = "human:test";

#[test]
fn rs_usage_status_notice_refusal_through_production_entry() {
    // Usage status is implemented; an unseeded project refuses at
    // the production bindings lookup with NotFound and prints no view.
    let harness = harness::Prod::new();
    let data_dir = harness.data_dir().to_path_buf();
    println!("INT-F-USAGE-RULES-35-RS data_dir={}", data_dir.display());
    let argv: Vec<String> = ["usage", "status", "--project", PROJECT, "--actor", ACTOR]
        .iter()
        .map(|word| word.to_string())
        .collect();
    let context = GlobalContext {
        data_dir: data_dir.clone(),
        data_source: "int-f-usage-rules-35-rs".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let handlers = wefton::n01_commands::handlers();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let result: Result<ExitCode, CompositionFailure> =
        wefton_cli::compose::run_installed_command_with_handlers(
            &argv,
            context,
            wefton::n01_commands::sandbox,
            &handlers,
            &mut stdout,
            &mut stderr,
        );
    let failure = match result {
        Err(failure) => failure,
        Ok(exit) => panic!("usage status must refuse, got outcome {exit:?}"),
    };
    assert_eq!(
        failure.cause.code,
        ErrorCode::NotFound,
        "unexpected code: {:?}",
        failure.cause
    );
    assert_eq!(
        failure.cause.details.get("id"),
        Some(&JsonValue::String(PROJECT.to_owned())),
        "unexpected detail: {:?}",
        failure.cause
    );
    assert!(stdout.is_empty(), "a refusal prints no view");
    assert!(
        stderr.is_empty(),
        "a refused entry writes no dispatcher text"
    );
}
