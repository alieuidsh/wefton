//! Check both platform catalogs against command implementations. Search
//! production input expressions only, never help, examples or declarations.
//! For shared parsers check the actual consumer as well (a parse alone
//! would, for example, allow a report summary on "task close").
use wefton_feature_ports::commands::catalog;

macro_rules! readers {
    ($($path:literal),+) => {
        &[$(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/", $path, ".rs"))),+]
    }
}

fn implementations(route: &str) -> &'static [&'static str] {
    let mut words = route.split_whitespace();
    match (words.next().unwrap(), words.next().unwrap_or_default()) {
        ("agent", "ask") => readers!("app_entry/n01_ask", "commands/agent_linux"),
        ("agent", "spawn") => readers!("app_entry/n01_agent", "commands/agent_linux"),
        ("agent", _) => readers!("commands/agent", "commands/agent_linux"),
        ("api-route", _) => readers!("api_route_command"),
        ("backup", _) => readers!("backup_command"),
        ("batch", _) => readers!("../../cli/src/cli_batch"),
        ("browser", _) => readers!("commands/browser_linux"),
        ("context", _) => readers!("context_command"),
        ("desktop", _) => readers!("commands/desktop"),
        ("dispatch", "launch") => readers!("dispatch_command/launch"),
        ("dispatch", "plan") => readers!("dispatch_command/planning"),
        ("dispatch", "show") => readers!("dispatch_command"),
        ("dispatch", _) => readers!("dispatch_command/telemetry"),
        ("doctor", _) => readers!("doctor_command", "win_check", "win_sandbox_command"),
        ("find", _) => readers!("code_index_command"),
        ("home", _) => readers!("home_openings"),
        ("index", _) => readers!("code_index_command"),
        ("index-status", _) => readers!("agent_facade"),
        ("leader", _) => readers!("commands/leader_linux"),
        ("library", _) => readers!("library_command"),
        ("login", _) => readers!("login_command", "windows_login_command"),
        ("maintenance", _) => readers!("maintenance_command"),
        ("mcp", _) => readers!("main"),
        ("mcp-server", _) => readers!("../../cli/src/mcp_intake_cli"),
        ("message", "resend") => readers!("message_resend"),
        ("message", "send") => readers!("message_send"),
        ("message", _) => readers!("message_command"),
        ("mod", _) => readers!("commands/mod_command"),
        ("models", _) => readers!("models_command"),
        ("optimize", _) => readers!("optimizer", "optimizer/report"),
        ("outline", _) => readers!("agent_facade"),
        ("project", "open" | "move") => readers!("commands/project_open"),
        ("project", "checks") => readers!("project_checks_command"),
        ("project", "memory") => readers!("project_memory_command"),
        ("project", "limits") => readers!("project_limits_command"),
        ("promise", _) => readers!("promise_command"),
        ("relations", _) => readers!("agent_facade"),
        ("resource", _) => readers!("context_command"),
        ("result", _) => readers!("commands/result"),
        ("review", "ledger") => readers!("n01_review_ledger"),
        ("review", _) => readers!("n01_commands_review", "n01_review_refs"),
        ("runner", _) => readers!("runner_command"),
        ("runtime", _) => readers!("runtime_community_command"),
        ("runtime-hold", _) => readers!("runtime_hold_command"),
        ("sandbox", _) => readers!(
            "sandbox_command",
            "win_sandbox_command",
            "sandbox_probe_command"
        ),
        ("scorecard", _) => readers!("app_entry/scorecard_status"),
        ("search", _) => readers!("agent_facade"),
        ("session", _) => readers!(
            "../../sessions/src/session_command/command_flags",
            "commands/session"
        ),
        ("setup", _) => readers!(
            "app_entry/n01_setup",
            "app_entry/setup_real",
            "app_entry/setup_flow",
            "../../setup/src/n01_setup_args",
            "app_entry/host_probe"
        ),
        ("skill", _) => readers!("../../cli/src/skill_cli"),
        ("status", _) => readers!("commands/status_linux"),
        ("task", _) => readers!("task_close"),
        ("uninstall", _) => readers!("uninstall_command"),
        ("update", _) => readers!("update_command"),
        ("usage", _) => readers!("usage_command", "app_entry/usage_status"),
        ("wait", _) => readers!("wait_command"),
        ("web", _) => readers!("commands/web_linux"),
        ("inbox", _) => readers!("inbox_command"),
        ("project", "set-main-branch") => readers!("commands/project_open"),
        ("red-list", _) => readers!("red_list_command"),
        ("settings", _) => readers!("settings_command"),
        _ => &[],
    }
}

fn access(source: &str, name: &str) -> bool {
    let plain = format!("\"{name}\"");
    let option = format!("\"--{name}\"");
    let inline = format!("\"--{name}=\"");
    let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
    code.lines().any(|line| {
        let line = line.trim();
        if line.starts_with("//")
            || line.contains("=> {}")
            || line.contains(".flag(")
            || line.contains(".flag_raw(")
        {
            return false;
        }
        if name == "project"
            && (line.contains(".project_required(") || line.contains(".project(context)"))
        {
            return true;
        }
        if line.contains(&option) || line.contains(&inline) {
            return true;
        }
        line.split_once(&plain).is_some_and(|(before, after)| {
            after.trim_start().starts_with("=>")
                || after.trim_start().starts_with("if ")
                || before.trim_end().ends_with("==")
                || before.ends_with('(')
                || before.trim_end().ends_with(',')
                || (before.is_empty() && after == ",")
        })
    })
}

fn read(route: &str, name: &str) -> bool {
    // Process-wide options are consumed before dispatch, including on routes
    // that don't reparse them. Login confirmation is for the Windows console.
    match name {
        "actor" => return access(readers!("../../cli/src/caller")[0], name),
        "json" => return access(readers!("main")[0], name),
        "data-dir" => return access(readers!("context_command")[0], name),
        _ => {}
    }
    let files = implementations(route);
    if route == "doctor" && name == "no-canary" {
        // Linux looks up the remaining switch by name in the doctor catalog.
        return files[0].contains("find(DOCTOR, name)") && files[0].contains("run_canary = false");
    }
    if route == "desktop act" && matches!(name, "append" | "replace") {
        // Both field modes use the same flag lookup and become the action.
        return files[0]
            .contains(r#"for mode in ["append", "replace"].into_iter().filter(|m| flags.has(m))"#)
            && files[0].contains("step.action = mode.into()");
    }
    if !files.iter().any(|source| access(source, name)) {
        return false;
    }
    match route {
        "runner resume" => access(
            files[0]
                .split_once("fn run_resume(")
                .unwrap()
                .1
                .split_once("fn run_unit_stopped(")
                .unwrap()
                .0,
            name,
        ),
        "leader release" if name != "project" => files[0]
            .lines()
            .any(|l| l.contains("action == \"release\"") && access(l, name)),
        "task close" | "task report" if name != "project" => {
            let (start, end) = if route == "task close" {
                ("&crate::close_sequence::CloseRequest {", "&mut ||")
            } else {
                (
                    "&wefton_messages::task_lifecycle::TaskReportRequest {",
                    "worker",
                )
            };
            let body = files[0]
                .split_once(start)
                .unwrap()
                .1
                .split_once(end)
                .unwrap()
                .0;
            let field = match name {
                "owner-epoch" => "epoch",
                "waive-review" => "waive",
                "answered" => "answer_seat",
                "drop" => return files[0].contains("task_lifecycle::drop_task("),
                "artifact" => "artifacts",
                "check" => "checks",
                other => other,
            };
            body.split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| word == field)
        }
        "backup restore" => {
            let field = name.trim_end_matches("-file").replace('-', "_");
            readers!("../../storage/src/st_backup")[0].contains(&format!("request.{field}"))
        }
        _ => true,
    }
}

#[test]
fn every_command_option_has_a_reader() {
    let mut missing = std::collections::BTreeSet::new();
    for group in catalog::GROUPS {
        for route in group.routes {
            for windows in [false, true] {
                for flag in route.flags_for_windows(windows) {
                    if !read(route.route, flag.name) {
                        missing.insert(format!("{} --{}", route.route, flag.name));
                    }
                }
            }
        }
    }
    assert!(missing.is_empty(), "no command reader for {missing:?}");
}

#[test]
fn sibling_or_unused_parsing_does_not_count_as_a_reader() {
    for (route, name) in [
        ("runner resume", "project"),
        ("task close", "summary"),
        ("task report", "force"),
        ("leader release", "ttl"),
        ("backup restore", "replace-audit"),
        ("agent ask", "unused-future-flag"),
    ] {
        assert!(!read(route, name), "{route} --{name}");
    }
}
