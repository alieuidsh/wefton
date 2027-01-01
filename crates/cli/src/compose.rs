pub type ServiceConstructor = fn(
    &wefton_state_ports::compose::StateInputs,
    &wefton_execution_ports::compose::ExecutionInputs,
    &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError>;

pub type ExecutionFactory = std::sync::Arc<
    dyn Fn(
            &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
            &wefton_feature_ports::commands::GlobalContext,
            &wefton_state_ports::compose::StateInputs,
            Option<&wefton_execution_ports::runner_host::RunnerLaunchSnapshot>,
        ) -> Result<
            crate::compose::ExecutionFactoryOutput,
            wefton_foundation::core_error::WeftonError,
        > + Send
        + Sync,
>;

#[derive(Clone)]
pub struct ServiceFactories {
    _state: fn(
        &wefton_feature_ports::commands::GlobalContext,
        &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    ) -> Result<
        crate::compose::StateFactoryOutput,
        wefton_foundation::core_error::WeftonError,
    >,
    _execution: ExecutionFactory,
    _constructors: Vec<crate::compose::ServiceConstructor>,
    _cleanup_capacity: usize,
    _profile: wefton_feature_ports::compose::ServiceGraphProfile,
}

pub fn service_factories(
    _state: fn(
        &wefton_feature_ports::commands::GlobalContext,
        &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    ) -> Result<
        crate::compose::StateFactoryOutput,
        wefton_foundation::core_error::WeftonError,
    >,
    _execution: ExecutionFactory,
    _constructors: Vec<crate::compose::ServiceConstructor>,
    _cleanup_capacity: usize,
) -> crate::compose::ServiceFactories {
    ServiceFactories {
        _state,
        _execution,
        _constructors,
        _cleanup_capacity,
        _profile: wefton_feature_ports::compose::ServiceGraphProfile::Full,
    }
}

impl std::fmt::Debug for ServiceFactories {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceFactories")
            .field("profile", &self._profile)
            .field("cleanup_capacity", &self._cleanup_capacity)
            .finish_non_exhaustive()
    }
}

pub fn with_profile(
    mut factories: ServiceFactories,
    profile: wefton_feature_ports::compose::ServiceGraphProfile,
) -> ServiceFactories {
    factories._profile = profile;
    factories
}

pub type StateFactoryOutput = (
    wefton_state_ports::compose::StateInputs,
    Vec<wefton_feature_ports::compose::ServiceCleanupRegistration>,
);

pub type ExecutionFactoryOutput = (
    wefton_execution_ports::compose::ExecutionInputs,
    Vec<wefton_feature_ports::compose::ServiceCleanupRegistration>,
);

pub struct ServiceSet {
    _state: Option<wefton_state_ports::compose::StateInputs>,
    _execution: Option<wefton_execution_ports::compose::ExecutionInputs>,
    _graph: wefton_feature_ports::compose::ServiceGraph,
    _services: std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
}

impl ServiceSet {
    pub fn handles(&self) -> std::sync::Arc<wefton_feature_ports::compose::ServiceHandles> {
        self._services.clone()
    }

    pub fn state_inputs(&self) -> Option<&wefton_state_ports::compose::StateInputs> {
        self._state.as_ref()
    }

    pub fn execution_inputs(&self) -> Option<&wefton_execution_ports::compose::ExecutionInputs> {
        self._execution.as_ref()
    }
}

pub struct CompositionFailure {
    pub cause: wefton_foundation::core_error::WeftonError,
    pub cleanup_error: Option<wefton_foundation::core_error::WeftonError>,
    pub pending: Option<Box<crate::compose::ServiceSet>>,
}

pub fn close_service_set(
    _set: &mut crate::compose::ServiceSet,
    _deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    wefton_feature_ports::compose::close_service_graph(&mut _set._graph, _deadline)?;
    _set._execution = None;
    _set._state = None;
    Ok(())
}

pub fn compose(
    factories: &crate::compose::ServiceFactories,
    _context: &wefton_feature_ports::commands::GlobalContext,
    _runner_launch: Option<&wefton_execution_ports::runner_host::RunnerLaunchSnapshot>,
) -> Result<crate::compose::ServiceSet, crate::compose::CompositionFailure> {
    compose_with_deadline(factories, _context, _runner_launch, &composition_deadline())
}

pub fn compose_with_deadline(
    factories: &ServiceFactories,
    context: &wefton_feature_ports::commands::GlobalContext,
    runner_launch: Option<&wefton_execution_ports::runner_host::RunnerLaunchSnapshot>,
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<ServiceSet, CompositionFailure> {
    use wefton_feature_ports::compose::{
        open_service_graph, service_graph_with_profile, service_handles,
    };
    let graph = service_graph_with_profile(factories._cleanup_capacity, factories._profile)
        .map_err(|cause| CompositionFailure {
            cause,
            cleanup_error: None,
            pending: None,
        })?;
    let handles = std::sync::Arc::new(service_handles(&graph));
    let mut set = ServiceSet {
        _state: None,
        _execution: None,
        _graph: graph,
        _services: handles,
    };
    let result = (|| {
        let (state, _receipts) = (factories._state)(context, &set._services)?;
        set._state = Some(state);
        let state = set._state.as_ref().expect("state factory succeeded");
        let (execution, _receipts) =
            (factories._execution)(&set._services, context, state, runner_launch)?;
        set._execution = Some(execution);
        // Constructors consult the global runtime list repeatedly. Share the
        // connection while building services, leaving each lookup live.
        let reads = state.state.store().hold_read_connection();
        for constructor in &factories._constructors {
            constructor(
                state,
                set._execution
                    .as_ref()
                    .expect("execution factory succeeded"),
                &set._services,
            )?;
        }
        drop(reads);
        open_service_graph(&mut set._graph, deadline)
    })();
    match result {
        Ok(()) => Ok(set),
        Err(cause) => {
            let cleanup_error = close_service_set(&mut set, deadline).err();
            let pending = cleanup_error.as_ref().map(|_| Box::new(set));
            Err(CompositionFailure {
                cause,
                cleanup_error,
                pending,
            })
        }
    }
}

use crate::cli_output::ExitCode;
use wefton_feature_ports::commands::{CommandSpec, GlobalContext};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub fn run_installed_command(
    argv: &[String],
    context: GlobalContext,
    version: crate::command_registry::OutputHandler,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> Result<ExitCode, CompositionFailure> {
    run_installed_command_with_backup(argv, context, version, None, stdout, stderr)
}

pub fn run_installed_command_with_backup(
    argv: &[String],
    context: GlobalContext,
    version: crate::command_registry::OutputHandler,
    backup: Option<crate::command_registry::OutputHandler>,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> Result<ExitCode, CompositionFailure> {
    run_installed_command_with_owners(argv, context, version, backup, (None, None), stdout, stderr)
}

pub fn run_installed_command_with_owners(
    argv: &[String],
    context: GlobalContext,
    version: crate::command_registry::OutputHandler,
    backup: Option<crate::command_registry::OutputHandler>,
    owners: (
        Option<crate::command_registry::OutputHandler>,
        Option<crate::command_registry::OutputHandler>,
    ),
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> Result<ExitCode, CompositionFailure> {
    let mut handlers: Vec<(&str, crate::command_registry::OutputHandler)> = Vec::new();
    handlers.extend(backup.map(|handler| ("backup", handler)));
    handlers.extend(owners.0.map(|handler| ("task", handler)));
    handlers.extend(owners.1.map(|handler| ("sandbox", handler)));
    run_installed_command_with_handlers(argv, context, version, &handlers, stdout, stderr)
}

pub fn run_installed_command_with_handlers(
    argv: &[String],
    context: GlobalContext,
    version: crate::command_registry::OutputHandler,
    handlers: &[(&str, crate::command_registry::OutputHandler)],
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> Result<ExitCode, CompositionFailure> {
    run_installed_command_with_ports(argv, context, version, handlers, stdout, stderr, None)
}

pub fn run_installed_command_with_ports(
    argv: &[String],
    context: GlobalContext,
    version: crate::command_registry::OutputHandler,
    handlers: &[(&str, crate::command_registry::OutputHandler)],
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
    batch_ports: Option<crate::cli_batch::BatchPorts>,
) -> Result<ExitCode, CompositionFailure> {
    let result = (|| {
        let mut registry = installed_command_registry(context.clone(), version, handlers)?;
        registry.batch_ports = batch_ports;
        let exit = crate::cli_dispatch::dispatch(argv, &registry, &context, stdout, stderr)?;
        // Only the removed `sandbox init` points at setup. Bare `sandbox`
        // and other unknown words keep the one unknown-command line with
        // the guide pointer, so the leader reads exactly one redirect.
        if exit == ExitCode::UsageError
            && argv.first().is_some_and(|word| word == "sandbox")
            && argv.get(1).is_some_and(|word| word == "init")
        {
            writeln!(
                stderr,
                "{}",
                crate::ui_text::pick("use: wefton setup", "請改用：wefton setup")
            )
            .map_err(|error| WeftonError {
                code: ErrorCode::IoError,
                message: error.to_string(),
                details: Default::default(),
            })?;
        }
        Ok(exit)
    })();
    result.map_err(|cause| CompositionFailure {
        cause,
        cleanup_error: None,
        pending: None,
    })
}

#[allow(missing_docs)]
pub fn installed_command_registry(
    context: GlobalContext,
    version: crate::command_registry::OutputHandler,
    handlers: &[(&str, crate::command_registry::OutputHandler)],
) -> Result<crate::command_registry::RegisteredCommands, WeftonError> {
    installed_command_registry_for_target(context, version, handlers, cfg!(windows))
}

/// Build the registry with the specified target's help flags. Registration still uses
/// the handlers supplied by the caller.
pub fn installed_command_registry_for_target(
    context: GlobalContext,
    version: crate::command_registry::OutputHandler,
    handlers: &[(&str, crate::command_registry::OutputHandler)],
    windows: bool,
) -> Result<crate::command_registry::RegisteredCommands, WeftonError> {
    use crate::command_registry::{command_registry, register_batch, register_output_group};
    let registry = command_registry(
        context,
        std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    let handler_of = |group: &str| {
        handlers
            .iter()
            .find(|(name, _)| *name == group)
            .map(|(_, handler)| *handler)
    };
    register_output_group(
        &registry,
        CommandSpec {
            group: "version".into(),
            subcommands: Vec::new(),
            usage: vec![
                "version [--json] / print the wefton version and build info / 顯示 wefton 版本與建置資訊"
                    .into(),
            ],
        },
        version,
    )?;

    let backup = [("backup", BACKUP_ROUTES)];
    for (group, subcommands) in &backup {
        match handler_of(group) {
            Some(handler) => {
                register_output_group(
                    &registry,
                    command_spec(group, subcommands, windows),
                    handler,
                )?;
            }
            None => {
                let group = crate::commands::extension::extension_command_group(
                    command_spec(group, subcommands, windows),
                    refuse_n01_gap,
                );
                crate::commands::extension::register(&group, &registry)?;
            }
        }
    }
    register_batch(
        &registry,
        CommandSpec {
            group: "batch".into(),
            subcommands: Vec::new(),
            usage: vec![command_usage("batch", windows)],
        },
    )?;
    for (group, routes) in BOUND_ROUTES.iter() {
        if let Some(handler) = handler_of(group) {
            register_output_group(&registry, command_spec(group, routes, windows), handler)?;
        }
    }
    Ok(registry)
}

fn command_spec(group: &str, routes: &[(&str, &str)], windows: bool) -> CommandSpec {
    let subcommands: Vec<_> = routes
        .iter()
        .map(|(word, _)| *word)
        .filter(|word| !word.is_empty() && (windows || !windows_only_word(group, word)))
        .map(str::to_owned)
        .collect();
    let spec = wefton_feature_ports::commands::catalog::group(group)
        .expect("registered command has a catalog group");
    // Keep the declared word order, then lexical route order within a word.
    let mut sorted: Vec<_> = spec
        .routes
        .iter()
        .filter(|route| windows || !route.windows_only)
        .collect();
    sorted.sort_unstable_by_key(|route| route.route);
    let mut usage = Vec::new();
    for (word, _) in routes {
        for route in &sorted {
            if matches_word(route.route, group, word) {
                usage.push(route_usage(route, windows));
            }
        }
    }
    usage.extend(
        spec.extra_usage
            .iter()
            .map(|route| command_usage(route, windows)),
    );
    CommandSpec {
        group: group.to_owned(),
        subcommands,
        usage,
    }
}

/// Usage lines for a real group the registry on this platform does not
/// carry (a Linux-only group on Windows, or any group whose handler is
/// missing): the group's own routes plus its extra usage, with the
/// current platform's flags, so `--help` still prints usage for it.
/// `None` when the word names no catalog group.
pub(crate) fn off_platform_group_usage(group: &str, windows: bool) -> Option<Vec<String>> {
    let spec = wefton_feature_ports::commands::catalog::group(group)?;
    let mut usage: Vec<String> = spec
        .routes
        .iter()
        .map(|route| route_usage(route, windows))
        .collect();
    usage.extend(
        spec.extra_usage
            .iter()
            .map(|route| command_usage(route, windows)),
    );
    Some(usage)
}

/// The subcommands registered for `group` in the installed command table
/// (the same `BOUND_ROUTES` table that builds the `--help` text), in
/// registration order. Empty when the group is not in the table.
pub fn group_subcommands(group: &str) -> Vec<&'static str> {
    group_subcommands_for(group, cfg!(windows))
}

/// [`group_subcommands`] as the named system has them.
pub fn group_subcommands_for(group: &str, windows: bool) -> Vec<&'static str> {
    BOUND_ROUTES
        .iter()
        .find(|(name, _)| *name == group)
        .map(|(_, routes)| {
            routes
                .iter()
                .map(|(word, _)| *word)
                .filter(|word| !word.is_empty() && (windows || !windows_only_word(group, word)))
                .collect()
        })
        .unwrap_or_default()
}

fn matches_word(route: &str, group: &str, word: &str) -> bool {
    if word.is_empty() {
        return route == group;
    }
    route
        .strip_prefix(group)
        .and_then(|rest| rest.strip_prefix(' '))
        .and_then(|rest| rest.strip_prefix(word))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

/// Whether every route of this word exists on Windows only: elsewhere it is no word.
fn windows_only_word(group: &str, word: &str) -> bool {
    let mut routes = wefton_feature_ports::commands::catalog::group(group)
        .into_iter()
        .flat_map(|spec| spec.routes)
        .filter(|spec| matches_word(spec.route, group, word))
        .peekable();
    routes.peek().is_some() && routes.all(|spec| spec.windows_only)
}

fn command_usage(route: &str, windows: bool) -> String {
    let spec = wefton_feature_ports::commands::catalog::route(route)
        .expect("registered command has a flag declaration");
    route_usage(spec, windows)
}

fn route_usage(spec: &wefton_feature_ports::commands::catalog::RouteSpec, windows: bool) -> String {
    use std::fmt::Write as _;

    let route = spec.route;
    let mut usage = route.to_owned();
    if let Some(positional) = spec.positional {
        let _ = write!(usage, " {positional}");
    }
    for flag in spec.visible_flags(windows) {
        // The ordinary return goes back to its worker. Explain the two
        // repair-only choices together in the route's detailed help.
        if route == "task return" && matches!(flag.name, "to" | "base") {
            continue;
        }
        if route == "review promote" {
            if flag.name == "task" {
                usage.push_str(
                    " (--task <id> [--integration-ref <ref>] [--version <n>] | --batch <id> --version <n> --expect-tip <oid>)",
                );
            }
            if matches!(
                flag.name,
                "task" | "integration-ref" | "batch" | "expect-tip" | "version"
            ) {
                continue;
            }
        }
        usage.push(' ');
        if !flag.required {
            usage.push('[');
        }
        let _ = write!(usage, "--{}", flag.name);
        if let Some(value) = flag.value {
            let _ = write!(usage, " <{value}>");
        }
        if !flag.required {
            usage.push(']');
        }
    }
    if let Some(description) = spec.about {
        let _ = write!(usage, " / {description}");
    }
    usage
}

type GapRoutes = Vec<(&'static str, Vec<(&'static str, &'static str)>)>;

const BACKUP_ROUTES: &[(&str, &str)] = &[
    ("create", "wefton_storage::st_backup::create_backup"),
    ("restore", "wefton_storage::st_backup::restore_backup"),
    ("verify", "wefton_storage::st_backup::verify_backup"),
];

static BOUND_ROUTES: std::sync::LazyLock<GapRoutes> = std::sync::LazyLock::new(|| {
    wefton_feature_ports::commands::catalog::bound_groups()
        .into_iter()
        .map(|spec| {
            (
                spec.group,
                spec.words.iter().map(|word| (*word, "")).collect(),
            )
        })
        .collect()
});

fn refuse_n01_gap(argv: &[String], _: &GlobalContext) -> Result<ExitCode, WeftonError> {
    let group = argv.first().map(String::as_str);
    let subcommand = argv.get(1).map(String::as_str);
    let backup = [("backup", BACKUP_ROUTES)];
    let gap = backup.iter().find_map(|(word, routes)| {
        if Some(*word) != group {
            return None;
        }
        routes.iter().find_map(|(sub, owner)| {
            if sub.is_empty() || Some(*sub) == subcommand {
                Some(*owner)
            } else {
                None
            }
        })
    });
    let (code, message, reason) = match gap {
        Some(owner) => (
            ErrorCode::Unsupported,
            format!("not built: {owner}"),
            "not_built",
        ),
        None => (
            ErrorCode::InvalidInput,
            "unknown or missing subcommand".to_owned(),
            "usage_error",
        ),
    };
    Err(WeftonError {
        code,
        message,
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
    })
}

fn composition_deadline() -> wefton_contracts::platform_records::PlatformDeadline {
    wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "service-composition".into(),
        phase: "composition".into(),
        remaining_ms: 0,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    }
}

#[cfg(test)]
#[path = "compose_tests.rs"]
mod tests;
