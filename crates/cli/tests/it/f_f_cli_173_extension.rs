//! ACCEPTANCE:

use wefton_cli::{cli_output::ExitCode, compose::run_installed_command_with_handlers};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

fn version(
    _: &[String],
    _: &GlobalContext,
    _: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    Ok(ExitCode::Success)
}

#[test]
fn backup_fallback_is_registered_and_dispatched() {
    let context = GlobalContext {
        data_dir: "data".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let result = run_installed_command_with_handlers(
        &["backup".into(), "create".into()],
        context,
        version,
        &[],
        &mut Vec::new(),
        &mut Vec::new(),
    );
    assert!(matches!(result, Ok(ExitCode::NotBuilt)));
}
