//! ACCEPTANCE:
#![cfg(target_os = "linux")]
use wefton_feature_ports::commands::{CommandRegistry, CommandSpec, GlobalContext};

fn context() -> GlobalContext {
    GlobalContext {
        data_dir: std::path::PathBuf::new(),
        data_source: "none".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    }
}

fn unused(
    _: &[String],
    _: &GlobalContext,
    _: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    unreachable!("only enumerate the production registry here")
}

/// The same registry and loop `wefton mcp` builds in
/// `crates/wefton/src/main.rs` (`installed_command_registry` + `run_loop`).
fn production_registry() -> wefton_cli::command_registry::RegisteredCommands {
    let handlers = wefton::installed_command_handlers(unused, unused);
    wefton_cli::compose::installed_command_registry(context(), unused, &handlers).unwrap()
}

fn tools_list(
    registry: &wefton_cli::command_registry::RegisteredCommands,
) -> Vec<serde_json::Value> {
    let resolved = registry.global_context();
    let line = "{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"tools/list\"}\n";
    let mut output = Vec::new();
    let mut reader = std::io::BufReader::new(line.as_bytes());
    wefton_cli::mcp_stdio::run_loop(
        &mut reader,
        &mut output,
        registry,
        &|_| Ok(resolved.clone()),
        &wefton_cli::mcp_stdio::McpSessionConfig::legacy(),
    )
    .unwrap();
    let frame: serde_json::Value = serde_json::from_slice(&output).unwrap();
    frame["result"]["tools"].as_array().unwrap().clone()
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .any(|token| token == word)
}

fn description_ok(name: &str, description: &str, subcommands: &[String]) -> bool {
    description != name
        && description.chars().count() >= 20
        && subcommands.iter().all(|sub| has_word(description, sub))
}

#[test]
fn opt_o09a_mcp_tool_descriptions_acceptance() {
    let registry = production_registry();
    let specs: Vec<_> = registry
        .commands()
        .into_iter()
        .filter(|spec| spec.group != "update")
        .collect();
    let tools = tools_list(&registry);
    assert_eq!(tools.len(), specs.len(), "one tool per offered group");

    // (4) Pin tool names and schemas, including the structured library arguments.
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "version",
            "backup",
            "batch",
            "agent",
            "leader",
            "context",
            "desktop",
            "doctor",
            "guide",
            "find",
            "index",
            "library",
            "login",
            "maintenance",
            "mcp",
            "message",
            "mod",
            "project",
            "red-list",
            "home",
            "resource",
            "result",
            "review",
            "models",
            "runtime",
            "runtime-hold",
            "settings",
            "runner",
            "optimize",
            "scorecard",
            "session",
            "uninstall",
            "skill",
            "setup",
            "status",
            "inbox",
            "task",
            "promise",
            "usage",
            "wait",
            "dispatch",
            "search",
            "api-route",
            "relations",
            "outline",
            "index-status",
            "mcp-server",
            "web",
            "browser",
        ]
    );
    // (4) Pin tool schemas by shape. Every catalog group gets
    // a typed schema from the catalog (subcommand, one snake_case property
    // per flag, args for positionals); only off-catalog tools keep
    // args-only. The legacy list has no wefton_find/wefton_library_status
    // entries; their arms stay for the schema builder they share.
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object", "schema type of {name}");
        assert_eq!(
            schema["additionalProperties"], false,
            "schema seal of {name}"
        );
        let properties = schema["properties"].as_object().unwrap();
        assert_eq!(properties["args"]["type"], "array", "schema args of {name}");
        let Some(group) = wefton_feature_ports::commands::catalog::group(name) else {
            assert_eq!(properties.len(), 1, "off-catalog {name} keeps args-only");
            continue;
        };
        for route in group.routes {
            for flag in route.flags {
                let snake = flag.name.replace('-', "_");
                assert!(
                    properties.contains_key(&snake),
                    "schema of {name} names --{}",
                    flag.name
                );
            }
        }
        let suffixes: Vec<&str> = group
            .routes
            .iter()
            // A Windows-only route is offered only there, like the help.
            .filter(|route| cfg!(windows) || !route.windows_only)
            .map(|route| route.route.strip_prefix(name).unwrap_or(route.route))
            .map(|rest| rest.strip_prefix(' ').unwrap_or(rest))
            .filter(|suffix| !suffix.is_empty())
            .collect();
        if suffixes.is_empty() {
            assert!(
                !properties.contains_key("subcommand"),
                "bare {name} takes no subcommand"
            );
        } else {
            let consts: Vec<&str> = properties["subcommand"]["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["const"].as_str().unwrap())
                .collect();
            for suffix in &suffixes {
                assert!(
                    consts.contains(suffix),
                    "schema of {name} offers route {suffix}: {consts:?}"
                );
            }
        }
    }

    // (1) Every tool description: not the name, at least 20 characters, and
    // containing each subcommand the parser table (CommandSpec) defines.
    let mut violations = Vec::new();
    for spec in &specs {
        let name = spec.group.split_whitespace().next().unwrap_or(&spec.group);
        let tool = tools
            .iter()
            .find(|tool| tool["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("tools/list has no tool for group {name}"));
        let description = tool["description"].as_str().unwrap_or_default();
        if spec.usage.is_empty() {
            violations.push(format!("{name}: empty usage list"));
        }
        if !description_ok(name, description, &spec.subcommands) {
            violations.push(format!(
                "{name}: description {description:?} is its name, under 20 characters, or missing a subcommand from {:?}",
                spec.subcommands
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "MCP tool descriptions violating acceptance (1): {}",
        violations.join("; ")
    );

    // (2) The session description names each real subcommand the session
    // parser accepts ("run" and "stop", parse_session_command).
    let session = tools
        .iter()
        .find(|tool| tool["name"] == "session")
        .expect("session tool");
    let session_description = session["description"].as_str().unwrap();
    for subcommand in ["run", "stop"] {
        assert!(
            has_word(session_description, subcommand),
            "session description must name subcommand {subcommand}: {session_description:?}"
        );
    }

    // (3) CLI help for a group prints the same usage lines as its MCP
    // description (one source: the CommandSpec usage list).
    for spec in &specs {
        assert!(
            !spec.usage.is_empty(),
            "{} usage list must not be empty",
            spec.group
        );
        let help = wefton_cli::cli_help::help_text(
            &registry,
            std::slice::from_ref(&spec.group),
            wefton_cli::cli_output::Language::En,
        );
        for line in &spec.usage {
            assert!(
                help.contains(line.as_str()),
                "help for {} must print usage line {line:?}; help was {help:?}",
                spec.group
            );
        }
        // The description leads with the group's one
        // sentence then keeps the usage lines from the same source.
        let sentence = wefton_cli::help_detail::group_sentence(
            spec.group.split_whitespace().next().unwrap_or(&spec.group),
        )
        .unwrap();
        let tool = tools
            .iter()
            .find(|tool| tool["name"].as_str() == spec.group.split_whitespace().next())
            .unwrap();
        let description = tool["description"].as_str().unwrap();
        assert!(
            description.starts_with(sentence),
            "{} description must lead with its sentence: {description:?}",
            spec.group
        );
        for line in &spec.usage {
            assert!(
                description.contains(line.as_str()),
                "{} description must keep usage line {line:?}",
                spec.group
            );
        }
    }
    let session_help = wefton_cli::cli_help::help_text(
        &registry,
        &["session".to_owned(), "run".to_owned()],
        wefton_cli::cli_output::Language::En,
    );
    assert!(
        session_help.contains("--agent"),
        "session run help must name the required --agent flag: {session_help:?}"
    );

    // (5) A new group registered with an empty usage list makes the (1)
    // predicate fail: tools/list would describe it by its own name.
    let probe = wefton_cli::command_registry::command_registry(
        context(),
        std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    wefton_cli::command_registry::register_output_group(
        &probe,
        CommandSpec {
            group: "o09a-empty-probe".into(),
            subcommands: vec!["run".into()],
            usage: Vec::new(),
        },
        |_, _, _| Ok(wefton_cli::cli_output::ExitCode::Success),
    )
    .unwrap();
    let probe_tools = tools_list(&probe);
    let probe_description = probe_tools[0]["description"].as_str().unwrap();
    assert!(
        !description_ok("o09a-empty-probe", probe_description, &["run".to_owned()],),
        "empty-usage probe must fail the (1) predicate, got {probe_description:?}"
    );
}
