use super::*;
use wefton_feature_ports::commands::CommandRegistry as _;

fn version_only(
    argv: &[String],
    _: &GlobalContext,
    stdout: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use crate::cli_version_status::{version_without_source, write_version};
    let args = &argv[1..];
    let info = version_without_source(args, env!("CARGO_PKG_VERSION"))?;
    write_version(args, &info, stdout)
}

#[test]
fn setup_help_lists_the_login_flags() {
    let context = GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let handlers: Vec<(&str, crate::command_registry::OutputHandler)> = [(
        "setup",
        ok_handler as crate::command_registry::OutputHandler,
    )]
    .into();
    let registry = installed_command_registry(context, version_only, &handlers).expect("registry");
    let text = crate::cli_help::help_text(
        &registry,
        &["setup".to_string()],
        crate::cli_output::Language::En,
    );
    for flag in ["--login-volume", "--login-file", "--login-not-before"] {
        assert!(text.contains(flag), "{text}");
    }
}

#[test]
fn agent_ask_help_names_every_accepted_flag() {
    let context = GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let handlers: Vec<(&str, crate::command_registry::OutputHandler)> = [(
        "agent",
        ok_handler as crate::command_registry::OutputHandler,
    )]
    .into();
    let registry = installed_command_registry(context, version_only, &handlers).expect("registry");
    let agent = registry
        .commands()
        .into_iter()
        .find(|spec| spec.group == "agent")
        .expect("agent group is registered");
    let ask: Vec<_> = agent
        .usage
        .iter()
        .filter(|line| line.starts_with("agent ask "))
        .map(String::as_str)
        .collect();
    assert_eq!(ask.len(), 1);
    for flag in [
        "--agent",
        "--task",
        "--task-text",
        "--project",
        "--actor",
        "--data-dir",
        "--from",
        "--request-id",
        "--model",
        "--effort",
        "--run",
        "--require-resource",
    ] {
        assert!(ask[0].contains(flag), "{}", ask[0]);
    }
    let text = crate::cli_help::help_text(
        &registry,
        &["agent".to_string(), "ask".to_string()],
        crate::cli_output::Language::En,
    );
    assert!(text.contains("--task-text <text>"));
}

#[test]
fn unfinished_commands_name_their_operation_owner() {
    let context = GlobalContext {
        data_dir: "/tmp/setup-data".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    for (group, command, owner) in [
        (
            "backup",
            "create",
            "wefton_storage::st_backup::create_backup",
        ),
        (
            "backup",
            "restore",
            "wefton_storage::st_backup::restore_backup",
        ),
    ] {
        let args = [group, command].map(str::to_owned);
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let result = run_installed_command(
            &args,
            context.clone(),
            version_only,
            &mut output,
            &mut errors,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
        assert_eq!(result, ExitCode::NotBuilt);
        assert!(output.is_empty());
        assert_eq!(errors, format!("not built: {owner}\n").as_bytes());
    }
}

#[test]
fn installed_entry_distinguishes_held_operation_from_unknown_subcommand() {
    wefton_testkit::test_lang::pin_process_lang();
    let context = GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    for (subcommand, expected, message) in [
        (
            "create",
            ExitCode::NotBuilt,
            "not built: wefton_storage::st_backup::create_backup\n",
        ),
        (
            "unknown",
            ExitCode::UsageError,
            "error: unknown or missing subcommand\n",
        ),
    ] {
        let argv = ["backup", subcommand].map(str::to_owned);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let outcome = run_installed_command(
            &argv,
            context.clone(),
            version_only,
            &mut stdout,
            &mut stderr,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
        assert_eq!(outcome, expected);
        assert!(stdout.is_empty());
        assert_eq!(stderr, message.as_bytes());
    }
}

fn ok_handler(
    _: &[String],
    _: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    out.write_all(b"ok\n").unwrap();
    Ok(ExitCode::Success)
}

#[test]
fn injected_handlers_replace_the_not_built_refusal() {
    let context = GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let handlers: Vec<(&str, crate::command_registry::OutputHandler)> =
        ["agent", "maintenance", "project", "review", "status"]
            .into_iter()
            .map(|group| (group, ok_handler as crate::command_registry::OutputHandler))
            .collect();
    for route in [
        &["agent", "spawn"][..],
        &["agent", "retire"][..],
        &["maintenance"][..],
        &["maintenance", "pass"][..],
        &["project", "open"][..],
        &["review", "assign"][..],
        &["review", "record"][..],
        &["status"][..],
    ] {
        let argv: Vec<String> = route.iter().map(|word| word.to_string()).collect();
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let outcome = run_installed_command_with_handlers(
            &argv,
            context.clone(),
            version_only,
            &handlers,
            &mut stdout,
            &mut stderr,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
        assert_eq!(outcome, ExitCode::Success, "{route:?}");
        assert_eq!(stdout, b"ok\n");
    }
}

#[test]
fn task_and_maintenance_gaps_are_shadowed_by_bound_handlers() {
    let context = GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let handlers: Vec<(&str, crate::command_registry::OutputHandler)> = ["task", "maintenance"]
        .into_iter()
        .map(|group| (group, ok_handler as crate::command_registry::OutputHandler))
        .collect();
    for route in [
        &["task", "close"][..],
        &["task", "precheck"][..],
        &["task", "report"][..],
        &["maintenance"][..],
        &["maintenance", "pass"][..],
    ] {
        let argv: Vec<String> = route.iter().map(|word| word.to_string()).collect();
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let outcome = run_installed_command_with_handlers(
            &argv,
            context.clone(),
            version_only,
            &handlers,
            &mut stdout,
            &mut stderr,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
        assert_eq!(outcome, ExitCode::Success, "{route:?}");
        assert_eq!(stdout, b"ok\n", "{route:?}");
        assert!(stderr.is_empty(), "{route:?}");
    }
}

#[test]
fn task_registry_lists_supported_commands_and_refuses_cancel() {
    let routes = BOUND_ROUTES
        .iter()
        .find(|(group, _)| *group == "task")
        .expect("task routes are registered");
    assert_eq!(
        routes.1.len(),
        12,
        "task routes include reply and waive-dependency"
    );
    let spec = command_spec("task", &routes.1, cfg!(windows));
    assert_eq!(
        spec.subcommands,
        [
            "close",
            "precheck",
            "report",
            "create",
            "show",
            "reply",
            "waive-checks",
            "return",
            "list",
            "hand-over",
            "set-due",
            "waive-dependency",
        ]
    );
    assert_eq!(spec.usage.len(), 12);
    assert!(spec.usage[0].starts_with("task close <task-id> "));
    assert!(spec.usage[1].starts_with("task precheck [<task-id>] "));
    assert!(spec.usage[2].starts_with("task report <task-id> "));
    assert!(spec.usage[0].contains("--waive-review"));
    assert!(!spec.usage[2].contains("--waive-review"));
    assert!(!spec.usage[0].contains("--summary"));
    assert!(spec.usage[2].contains("--summary"));
    assert!(spec.usage[1].contains("--json"));
    assert!(spec.usage[3].starts_with("task create "));
    assert!(spec.usage[3].contains("--brief-file <path>"));
    assert!(spec.usage[3].contains("[--tier <T0|T1|T2|T3>]"));
    assert!(spec.usage[4].starts_with("task show <task-id> "));
    assert!(spec.usage[4].contains("--brief-raw"));
    assert!(!spec.usage.join("\n").contains("cancel"));
    assert!(spec.usage[5].starts_with("task reply <turn-id> "));
    assert!(spec.usage[5].contains("--project <id>"));
    assert!(spec.usage[6].starts_with("task waive-checks <task-id> "));
    assert!(spec.usage[6].contains("--reason <text>"));
    assert!(spec.usage[7].starts_with("task return <task-id> "));
    assert!(spec.usage[7].contains("--reason <text>"));
    assert!(spec.usage[8].starts_with("task list "));
    assert!(spec.usage[8].contains("--project <id>"));
    assert!(spec.usage[9].starts_with("task hand-over <task-id> "));
    assert!(spec.usage[10].starts_with("task set-due <task-id> "));
    assert!(spec.usage[3].contains("--due <when>"));
    assert!(spec.usage[11].starts_with("task waive-dependency <task-id> "));
    assert!(spec.usage[11].contains("--depends-on <task-id>"));
    // `task cancel` is not a bound route, but the gap table must not
    // swallow it either: it reaches the group handler, whose own
    // dispatch refuses unknown subcommands.
    let context = GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let handlers: Vec<(&str, crate::command_registry::OutputHandler)> =
        [("task", ok_handler as crate::command_registry::OutputHandler)].into();
    let argv = ["task", "cancel"].map(str::to_owned);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = run_installed_command_with_handlers(
        &argv,
        context,
        version_only,
        &handlers,
        &mut stdout,
        &mut stderr,
    )
    .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
    assert_eq!(outcome, ExitCode::Success);
    assert_eq!(stdout, b"ok\n");
}

#[test]
fn setup_sandbox_group_removed_hint() {
    let context = GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let argv = vec!["sandbox".to_owned(), "init".to_owned()];
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let result =
        run_installed_command_with_handlers(&argv, context, version_only, &[], &mut out, &mut err)
            .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
    assert_eq!(result, ExitCode::UsageError);
    assert!(String::from_utf8(err).unwrap().contains("wefton setup"));
}

#[test]
fn bare_sandbox_prints_one_redirect() {
    let context = GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    for argv in [
        vec!["sandbox".to_owned()],
        vec!["sandbox".to_owned(), "setup".to_owned()],
    ] {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let result = run_installed_command_with_handlers(
            &argv,
            context.clone(),
            version_only,
            &[],
            &mut out,
            &mut err,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
        assert_eq!(result, ExitCode::UsageError, "{argv:?}");
        let err = String::from_utf8(err).unwrap();
        assert!(err.contains("wefton guide windows"), "{argv:?}: {err}");
        assert!(
            !err.contains("wefton setup"),
            "{argv:?}: two redirects: {err}"
        );
    }
}

#[test]
fn maint_removed_groups_print_a_short_hint() {
    let context = GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let groups = ["cleanup", "prune", "maintenance"];
    let handlers: Vec<(&str, crate::command_registry::OutputHandler)> = groups
        .into_iter()
        .map(|group| (group, ok_handler as crate::command_registry::OutputHandler))
        .collect();
    for route in [&["prune"][..], &["cleanup", "retry"][..]] {
        let argv: Vec<String> = route.iter().map(|word| word.to_string()).collect();
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let outcome = run_installed_command_with_handlers(
            &argv,
            context.clone(),
            version_only,
            &handlers,
            &mut stdout,
            &mut stderr,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
        assert_eq!(outcome, ExitCode::UsageError, "{route:?}");
        let stderr = String::from_utf8(stderr).unwrap();
        assert!(stderr.contains("unknown command"), "{route:?}: {stderr}");
        assert!(
            stderr.ends_with("use: wefton maintenance / 請改用：wefton maintenance\n"),
            "{route:?}: {stderr}"
        );
        assert!(stdout.is_empty());
    }
    let (_, routes) = BOUND_ROUTES
        .iter()
        .find(|(group, _)| *group == "maintenance")
        .unwrap();
    assert!(
        command_spec("maintenance", routes, cfg!(windows))
            .subcommands
            .is_empty()
    );
    for group in &["cleanup", "prune"] {
        assert!(BOUND_ROUTES.iter().all(|(bound, _)| bound != group));
    }
}

#[test]
fn runner_routes_are_bound_to_the_application_handler() {
    let (_, routes) = BOUND_ROUTES
        .iter()
        .find(|(group, _)| *group == "runner")
        .unwrap();
    assert_eq!(
        command_spec("runner", routes, cfg!(windows)).subcommands,
        ["start", "stop", "status", "run", "resume", "watchdog"]
    );
}

#[test]
fn review_routes_are_bound_to_the_application_handler() {
    let (_, routes) = BOUND_ROUTES
        .iter()
        .find(|(group, _)| *group == "review")
        .unwrap();
    assert_eq!(
        command_spec("review", routes, cfg!(windows)).subcommands,
        [
            "assign",
            "bisect",
            "integrate",
            "ledger",
            "promote",
            "record",
            "verify"
        ]
    );
}

#[test]
fn skill_is_bound_to_the_application_handler() {
    let (_, routes) = BOUND_ROUTES
        .iter()
        .find(|(group, _)| *group == "skill")
        .unwrap();
    assert_eq!(
        command_spec("skill", routes, cfg!(windows)).subcommands,
        ["add", "list", "remove", "route"]
    );
}

fn backup_context() -> GlobalContext {
    GlobalContext {
        data_dir: "unused".into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    }
}

#[test]
fn extension_constructor_preserves_metadata_and_handler() {
    use crate::command_registry::command_registry;
    use crate::commands::extension::{extension_command_group, register};
    let live = command_registry(
        backup_context(),
        std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    let group = extension_command_group(
        command_spec("backup", BACKUP_ROUTES, cfg!(windows)),
        refuse_n01_gap,
    );
    register(&group, &live).unwrap();
    let commands = live.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].group, "backup");
    assert_eq!(commands[0].subcommands, ["create", "restore", "verify"]);
    let argv = ["backup", "create"].map(str::to_owned);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome =
        crate::cli_dispatch::dispatch(&argv, &live, &backup_context(), &mut stdout, &mut stderr)
            .unwrap();
    assert_eq!(outcome, ExitCode::NotBuilt);
    assert_eq!(
        stderr,
        b"not built: wefton_storage::st_backup::create_backup\n"
    );
}

#[test]
fn extension_register_preserves_duplicate_error() {
    use crate::command_registry::command_registry;
    use crate::commands::extension::{extension_command_group, register};
    let live = command_registry(
        backup_context(),
        std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    let group = extension_command_group(
        command_spec("backup", BACKUP_ROUTES, cfg!(windows)),
        refuse_n01_gap,
    );
    register(&group, &live).unwrap();
    let error = register(&group, &live).unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert_eq!(live.commands().len(), 1);
    let argv = ["backup", "restore"].map(str::to_owned);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome =
        crate::cli_dispatch::dispatch(&argv, &live, &backup_context(), &mut stdout, &mut stderr)
            .unwrap();
    assert_eq!(outcome, ExitCode::NotBuilt);
    assert_eq!(
        stderr,
        b"not built: wefton_storage::st_backup::restore_backup\n"
    );
}

#[test]
fn installed_backup_uses_extension_registration() {
    let argv = ["backup", "create"].map(str::to_owned);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = run_installed_command_with_handlers(
        &argv,
        backup_context(),
        version_only,
        &[],
        &mut stdout,
        &mut stderr,
    )
    .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
    assert_eq!(outcome, ExitCode::NotBuilt);
    assert!(stdout.is_empty());
    assert_eq!(
        stderr,
        b"not built: wefton_storage::st_backup::create_backup\n"
    );
}

#[test]
fn installed_bound_backup_retains_output_handler() {
    let argv = ["backup", "create"].map(str::to_owned);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = run_installed_command_with_handlers(
        &argv,
        backup_context(),
        version_only,
        &[("backup", ok_handler)],
        &mut stdout,
        &mut stderr,
    )
    .unwrap_or_else(|failure| panic!("{}", failure.cause.message));
    assert_eq!(outcome, ExitCode::Success);
    assert_eq!(stdout, b"ok\n");
    assert!(stderr.is_empty());
}
