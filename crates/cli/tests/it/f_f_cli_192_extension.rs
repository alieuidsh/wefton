//! ACCEPTANCE:
use std::sync::Arc;
use wefton_cli::{cli_output::ExitCode, command_registry, commands::extension};
use wefton_feature_ports::commands::{CommandRegistry, CommandSpec, GlobalContext};
use wefton_foundation::core_error::WeftonError;

fn boundary(_: &[String], _: &GlobalContext) -> Result<ExitCode, WeftonError> {
    Ok(ExitCode::NotBuilt)
}

#[test]
fn extension_preserves_metadata_handler_and_duplicate_error() {
    let context = GlobalContext {
        data_dir: "data".into(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let registry = command_registry::command_registry(
        context.clone(),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    let spec = CommandSpec {
        group: "example".into(),
        subcommands: vec!["run".into()],
        usage: vec!["usage".into()],
    };
    let group = extension::extension_command_group(spec.clone(), boundary);
    extension::register(&group, &registry).unwrap();
    assert_eq!(registry.commands(), vec![spec]);
    assert!(extension::register(&group, &registry).is_err());
    assert_eq!(
        registry
            .invoke(&["example".into()], &context, &mut Vec::new())
            .unwrap(),
        3
    );
}
