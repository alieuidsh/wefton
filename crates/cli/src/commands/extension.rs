#[derive(Debug, Clone)]
pub struct ExtensionCommandGroup {
    _spec: wefton_feature_ports::commands::CommandSpec,
    _handler: crate::command_registry::CommandHandler,
}

pub fn extension_command_group(
    spec: wefton_feature_ports::commands::CommandSpec,
    handler: crate::command_registry::CommandHandler,
) -> crate::commands::extension::ExtensionCommandGroup {
    crate::commands::extension::ExtensionCommandGroup {
        _spec: spec,
        _handler: handler,
    }
}

pub fn register(
    group: &crate::commands::extension::ExtensionCommandGroup,
    registry: &crate::command_registry::RegisteredCommands,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    crate::command_registry::register_group(registry, group._spec.clone(), group._handler)
}
