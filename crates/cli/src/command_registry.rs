pub type CommandHandler =
    fn(
        &[String],
        &wefton_feature_ports::commands::GlobalContext,
    ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError>;

pub type OutputHandler =
    fn(
        &[String],
        &wefton_feature_ports::commands::GlobalContext,
        &mut dyn std::io::Write,
    ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError>;

#[derive(Debug, Clone, Copy)]
enum Handler {
    Batch,
    Plain(CommandHandler),
    Output(OutputHandler),
}

#[derive(Debug, Clone)]
pub struct RegisteredCommands {
    pub(crate) batch_ports: Option<crate::cli_batch::BatchPorts>,
    _commands: std::cell::RefCell<Vec<wefton_feature_ports::commands::CommandSpec>>,
    _handlers: std::cell::RefCell<Vec<Handler>>,
    _context: wefton_feature_ports::commands::GlobalContext,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
}

pub fn command_registry(
    _context: wefton_feature_ports::commands::GlobalContext,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
) -> crate::command_registry::RegisteredCommands {
    RegisteredCommands {
        batch_ports: None,
        _commands: std::cell::RefCell::new(Vec::new()),
        _handlers: std::cell::RefCell::new(Vec::new()),
        _context,
        _held,
    }
}

pub fn register_group(
    _registry: &crate::command_registry::RegisteredCommands,
    _spec: wefton_feature_ports::commands::CommandSpec,
    _handler: crate::command_registry::CommandHandler,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    register(_registry, _spec, Handler::Plain(_handler))
}

pub fn register_output_group(
    registry: &RegisteredCommands,
    spec: wefton_feature_ports::commands::CommandSpec,
    handler: OutputHandler,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    register(registry, spec, Handler::Output(handler))
}

pub(crate) fn register_batch(
    registry: &RegisteredCommands,
    spec: wefton_feature_ports::commands::CommandSpec,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    register(registry, spec, Handler::Batch)
}

fn register(
    registry: &RegisteredCommands,
    spec: wefton_feature_ports::commands::CommandSpec,
    handler: Handler,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if registry
        ._commands
        .borrow()
        .iter()
        .any(|s| s.group == spec.group)
    {
        return Err(registry_error(
            wefton_foundation::core_error::ErrorCode::Conflict,
            "command group already registered",
        ));
    }
    registry._commands.borrow_mut().push(spec);
    registry._handlers.borrow_mut().push(handler);
    Ok(())
}

/// Resolve the selected project before handing off to the various command
/// parsers, including those used by batch. Never infer a flag from the cwd.
fn with_project(argv: &[String], project: Option<&str>) -> Option<Vec<String>> {
    use wefton_feature_ports::commands::catalog;
    let project = project?;
    let end = argv
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(argv.len());
    let options = &argv[..end];
    if options
        .iter()
        .any(|arg| arg == "--project" || arg.starts_with("--project="))
    {
        return None;
    }
    let spec = catalog::group(options.first()?)?
        .routes
        .iter()
        .filter(|spec| {
            spec.route
                .split_whitespace()
                .enumerate()
                .all(|(i, word)| options.get(i).is_some_and(|arg| arg == word))
        })
        .max_by_key(|spec| spec.route.len())?;
    if !spec.flags.iter().any(|flag| flag.name == "project")
        // Context reports the source (flag, environment or saved). A
        // standalone bundle has no live project until a task is requested,
        // in either flag spelling. A hold clear without --project is a
        // global act; --project lifts pacing for one project instead.
        || spec.route == "context show"
        || spec.route == "runtime-hold clear"
        || (spec.route == "review ledger verify"
            && options
                .iter()
                .any(|arg| arg == "--bundle" || arg.starts_with("--bundle="))
            && !options
                .iter()
                .any(|arg| arg == "--task" || arg.starts_with("--task=")))
    {
        return None;
    }
    let mut args = options.to_vec();
    args.extend(["--project".into(), project.to_owned()]);
    args.extend_from_slice(&argv[end..]);
    Some(args)
}

impl wefton_feature_ports::commands::CommandRegistry for RegisteredCommands {
    fn register(
        &self,
        _spec: wefton_feature_ports::commands::CommandSpec,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        register_group(self, _spec, unavailable_handler)
    }
    fn invoke(
        &self,
        argv: &[String],
        context: &wefton_feature_ports::commands::GlobalContext,
        stdout: &mut dyn std::io::Write,
    ) -> Result<i32, wefton_foundation::core_error::WeftonError> {
        let word = argv.first().map(String::as_str).unwrap_or("");
        let word = if word == "--version" || word == "-v" {
            "version"
        } else {
            word
        };
        let index = self
            ._commands
            .borrow()
            .iter()
            .position(|spec| spec.group.split_whitespace().next() == Some(word))
            .ok_or_else(|| {
                registry_error(
                    wefton_foundation::core_error::ErrorCode::InvalidInput,
                    "command is not registered",
                )
            })?;
        let handler = self._handlers.borrow()[index];
        let selected = with_project(argv, context.project.as_deref());
        let argv = selected.as_deref().unwrap_or(argv);
        match handler {
            Handler::Batch => crate::cli_batch::run(argv, context, self, self.batch_ports, stdout),
            Handler::Plain(handler) => handler(argv, context),
            Handler::Output(handler) => handler(argv, context, stdout),
        }
        .map(crate::cli_output::exit_code)
    }
    fn commands(&self) -> Vec<wefton_feature_ports::commands::CommandSpec> {
        self._commands.borrow().clone()
    }
    fn global_context(&self) -> wefton_feature_ports::commands::GlobalContext {
        self._context.clone()
    }
    fn sanitized_output(&self, _text: &str) -> wefton_feature_ports::commands::SanitizedOutput {
        wefton_feature_ports::commands::SanitizedOutput {
            text: wefton_foundation::redact::scrub_secrets(_text, &self._held),
        }
    }
    fn help_schema(
        &self,
        _area: &str,
        _element: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(registry_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "command schemas are unavailable",
        ))
    }
    fn batch_result(
        &self,
        _request: &wefton_feature_ports::commands::BatchRequest,
    ) -> Result<
        Vec<wefton_feature_ports::commands::BatchOperationResult>,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::cli_batch::execute_batch(_request, self)
    }
    fn register_schema(
        &self,
        _area: &str,
        _element: &str,
        _schema: wefton_foundation::core_error::JsonValue,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(registry_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "command schemas are unavailable",
        ))
    }
}

fn registry_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.to_owned(),
        details: std::collections::BTreeMap::new(),
    }
}

fn unavailable_handler(
    _: &[String],
    _: &wefton_feature_ports::commands::GlobalContext,
) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    Err(registry_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "command handler is unavailable",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_feature_ports::commands::{CommandRegistry, CommandSpec, GlobalContext};

    fn handler(
        argv: &[String],
        context: &GlobalContext,
    ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        assert_eq!(argv, ["example", "argument"]);
        assert_eq!(context.data_dir, std::path::Path::new("data"));
        Ok(crate::cli_output::ExitCode::RuntimeFailure)
    }

    #[test]
    fn registered_group_is_visible_and_dispatch_invokes_handler() {
        let context = GlobalContext {
            data_dir: "data".into(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let registry = command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        let spec = CommandSpec {
            group: "example".into(),
            subcommands: vec![],
            usage: vec![],
        };
        register_group(&registry, spec.clone(), handler).unwrap();
        assert_eq!(registry.commands(), vec![spec.clone()]);
        assert!(register_group(&registry, spec, handler).is_err());
        let result = crate::cli_dispatch::dispatch(
            &["example".into(), "argument".into()],
            &registry,
            &context,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(result, crate::cli_output::ExitCode::RuntimeFailure);
    }

    #[test]
    fn every_project_route_receives_the_selected_project() {
        use wefton_feature_ports::commands::catalog;
        fn echo_args(
            argv: &[String],
            context: &GlobalContext,
            out: &mut dyn std::io::Write,
        ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError>
        {
            assert_eq!(context.project.as_deref(), Some("proj_env"));
            out.write_all(argv.join(" ").as_bytes()).unwrap();
            Ok(crate::cli_output::ExitCode::Success)
        }
        let context = GlobalContext {
            data_dir: "data".into(),
            data_source: "flag".into(),
            actor: None,
            project: Some("proj_env".into()),
            json_output: false,
            platform: std::env::consts::OS.into(),
        };
        let registry = command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        for group in catalog::GROUPS {
            register_output_group(
                &registry,
                CommandSpec {
                    group: group.group.into(),
                    subcommands: vec![],
                    usage: vec![],
                },
                echo_args,
            )
            .unwrap();
            for spec in group.routes {
                let invoke = |line: &str| {
                    let argv: Vec<_> = line.split_whitespace().map(str::to_owned).collect();
                    let mut out = Vec::new();
                    registry.invoke(&argv, &context, &mut out).unwrap();
                    String::from_utf8(out).unwrap()
                };
                let route = spec.route;
                if spec.flags.iter().any(|f| f.name == "project") {
                    let explicit = format!("{route} --project proj_flag");
                    assert_eq!(invoke(&explicit), explicit);
                    if route == "review promote" {
                        assert_eq!(
                            invoke("review promote -- --project"),
                            "review promote --project proj_env -- --project"
                        );
                        assert_eq!(
                            invoke("review promote --project=proj_flag"),
                            "review promote --project=proj_flag"
                        );
                    }
                    if route == "review ledger verify" {
                        for bundle in ["--bundle=b", "--bundle b"] {
                            let alone = format!("review ledger verify {bundle}");
                            assert_eq!(invoke(&alone), alone);
                            for task in ["--task=t", "--task t"] {
                                let line = format!("{alone} {task}");
                                assert_eq!(invoke(&line), format!("{line} --project proj_env"));
                            }
                        }
                    }
                    if route != "context show" && route != "runtime-hold clear" {
                        assert_eq!(invoke(route), format!("{route} --project proj_env"));
                        continue;
                    }
                }
                assert_eq!(invoke(route), route);
            }
        }
    }

    fn usage_refusal(
        _: &[String],
        _: &GlobalContext,
    ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::InvalidInput,
            message: "example needs an action; use: wefton example run".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("usage_error".into()),
            )]
            .into(),
        })
    }

    /// Windows ships the single `wefton.exe`, which `wefton` runs from cmd and PowerShell
    /// alike; a hint must name that command, not a `wefton.cmd` shim that is not installed.
    #[test]
    fn windows_hints_name_the_installed_command() {
        let context = GlobalContext {
            data_dir: "data".into(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "win32".into(),
        };
        let registry = command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        let spec = CommandSpec {
            group: "example".into(),
            subcommands: vec![],
            usage: vec![],
        };
        register_group(&registry, spec, usage_refusal).unwrap();
        assert_eq!(
            registry.sanitized_output("run `wefton example run`").text,
            "run `wefton example run`"
        );
        let mut stderr = Vec::new();
        let result = crate::cli_dispatch::dispatch(
            &["example".into()],
            &registry,
            &context,
            &mut Vec::new(),
            &mut stderr,
        )
        .unwrap();
        assert_eq!(result, crate::cli_output::ExitCode::UsageError);
        assert_eq!(
            String::from_utf8(stderr).unwrap(),
            "error: example needs an action; use: wefton example run\n"
        );
    }

    fn unknown_command_stderr(platform: &str, argv: &[&str]) -> String {
        let context = GlobalContext {
            data_dir: "data".into(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: platform.into(),
        };
        let registry = command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        for group in ["leader", "agent"] {
            let spec = CommandSpec {
                group: group.into(),
                subcommands: vec![],
                usage: vec![],
            };
            register_group(&registry, spec, usage_refusal).unwrap();
        }
        let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
        let mut stderr = Vec::new();
        let result =
            crate::cli_dispatch::dispatch(&argv, &registry, &context, &mut Vec::new(), &mut stderr)
                .unwrap();
        assert_eq!(result, crate::cli_output::ExitCode::UsageError);
        String::from_utf8(stderr).unwrap()
    }

    #[test]
    fn windows_names_linux_only_commands_instead_of_guessing() {
        // Help uses stdout even for a group unavailable on this platform.
        assert!(unknown_command_stderr("win32", &["find", "--help"]).is_empty());
        for argv in [&["index", "build"][..], &["find", "callees"][..]] {
            let stderr = unknown_command_stderr("win32", argv);
            assert_eq!(stderr.lines().count(), 1, "{stderr}");
            assert!(
                stderr.starts_with(&format!(
                    "unknown command: {} / 未知指令：{}; ",
                    argv[0], argv[0]
                )),
                "{stderr}"
            );
            assert!(
                stderr.contains("Windows") && stderr.contains("wefton guide"),
                "{stderr}"
            );
            assert!(!stderr.contains("did you mean"), "{stderr}");
        }
        assert!(
            unknown_command_stderr("linux", &["lead"]).contains("did you mean: wefton leader"),
            "other platforms keep the spelling guess"
        );
        assert!(
            !unknown_command_stderr("linux", &["index", "build"]).contains("did you mean"),
            "far words get no guess"
        );
    }

    static REACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn reached(
        _: &[String],
        _: &GlobalContext,
    ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        REACHED.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(crate::cli_output::ExitCode::Success)
    }

    /// A data directory left by a restore that did not finish is refused before any command
    /// uses it, with a message that names it and says what to do.
    #[test]
    fn data_dir_of_an_unfinished_restore_is_refused_before_any_command() {
        let data =
            std::env::temp_dir().join(format!("wefton-unfinished-restore-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        let context = GlobalContext {
            data_dir: data.clone(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let registry = command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        let spec = CommandSpec {
            group: "status".into(),
            subcommands: vec![],
            usage: vec![],
        };
        register_group(&registry, spec, reached).unwrap();
        let run = || {
            crate::cli_dispatch::dispatch(
                &["status".into()],
                &registry,
                &context,
                &mut Vec::new(),
                &mut Vec::new(),
            )
        };
        assert_eq!(run().unwrap(), crate::cli_output::ExitCode::Success);
        assert!(REACHED.swap(false, std::sync::atomic::Ordering::SeqCst));

        std::fs::write(data.join(wefton_foundation::RESTORE_INCOMPLETE_FILE), b"x").unwrap();
        let error = run().unwrap_err();
        let _ = std::fs::remove_dir_all(&data);
        assert!(!REACHED.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "data_dir_restore_incomplete".into()
            ))
        );
        let shown = data.display().to_string();
        assert_eq!(
            error.message,
            format!(
                "{shown} holds an unfinished restore and cannot be used; remove this folder and restore again into a new folder / {shown} 是未完成的還原，無法使用；請移除此資料夾，再還原到新的資料夾"
            )
        );
    }
}
