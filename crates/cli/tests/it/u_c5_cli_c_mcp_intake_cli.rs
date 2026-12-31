use std::collections::BTreeMap;
use std::io::Write;

use wefton_cli::cli_output::Language;
use wefton_cli::mcp_intake_cli::{
    AgentTokenIssueArgs, DecideArgs, ListArgs, McpCommand, McpProposeArgs, ReplayArgs, RevokeArgs,
    emit_agent_token, emit_mcp_output, parse_agent_token_issue, parse_mcp_command,
};
use wefton_feature_ports::intake::{IntakeState, ServerTransport};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::redact::{HeldValueRegistry, held_value_registry, register_held_value};

const USAGE: &str = "usage_error";

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| word.to_string()).collect()
}

fn parse_ok(list: &[&str]) -> McpCommand {
    match parse_mcp_command(&words(list)) {
        Ok(command) => command,
        Err(error) => panic!("unexpected usage error: {}", error.message),
    }
}

fn parse_err(list: &[&str]) -> WeftonError {
    match parse_mcp_command(&words(list)) {
        Ok(_) => panic!("expected a usage error for {list:?}"),
        Err(error) => error,
    }
}

fn issue_ok(list: &[&str]) -> AgentTokenIssueArgs {
    match parse_agent_token_issue(&words(list)) {
        Ok(args) => args,
        Err(error) => panic!("unexpected usage error: {}", error.message),
    }
}

fn issue_err(list: &[&str]) -> WeftonError {
    match parse_agent_token_issue(&words(list)) {
        Ok(_) => panic!("expected a usage error for {list:?}"),
        Err(error) => error,
    }
}

fn usage_of(error: &WeftonError) -> (ErrorCode, String, String) {
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    };
    (error.code, reason, error.message.clone())
}

fn propose_args(list: &[&str]) -> McpProposeArgs {
    match parse_ok(list) {
        McpCommand::Propose(args) => args,
        _ => panic!("expected a propose command for {list:?}"),
    }
}

fn decide_args(list: &[&str]) -> DecideArgs {
    match parse_ok(list) {
        McpCommand::Decide(args) => args,
        _ => panic!("expected a decide command for {list:?}"),
    }
}

fn revoke_args(list: &[&str]) -> RevokeArgs {
    match parse_ok(list) {
        McpCommand::Revoke(args) => args,
        _ => panic!("expected a revoke command for {list:?}"),
    }
}

fn replay_args(list: &[&str]) -> ReplayArgs {
    match parse_ok(list) {
        McpCommand::Replay(args) => args,
        _ => panic!("expected a replay command for {list:?}"),
    }
}

fn list_args(list: &[&str]) -> ListArgs {
    match parse_ok(list) {
        McpCommand::List(args) => args,
        _ => panic!("expected a list command for {list:?}"),
    }
}

fn base_propose() -> Vec<&'static str> {
    vec![
        "propose",
        "--project",
        "p",
        "--actor",
        "human:o",
        "--name",
        "search",
        "--purpose",
        "find documents",
        "--transport",
        "stdio",
        "--command",
        "/usr/local/bin/search-server",
        "--arg",
        "run",
        "--arg",
        "/work",
        "--env",
        "SEARCH_API_KEY",
        "--tool",
        "search",
        "--tool",
        "read",
    ]
}

fn base_issue() -> Vec<&'static str> {
    vec!["issue", "--project", "p", "--agent", "worker"]
}

fn without_flag(mut list: Vec<&'static str>, flag: &str) -> Vec<&'static str> {
    let index = list
        .iter()
        .position(|word| *word == flag)
        .expect("flag present in the base vector");
    list.drain(index..index + 2);
    list
}

fn with_pair(
    mut list: Vec<&'static str>,
    flag: &'static str,
    value: &'static str,
) -> Vec<&'static str> {
    list.push(flag);
    list.push(value);
    list
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn object(pairs: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
    )
}

fn emit(confirmation: Option<&str>, record: &JsonValue, held: &HeldValueRegistry) -> String {
    let mut sink: Vec<u8> = Vec::new();
    emit_mcp_output(confirmation, record, held, &mut sink).expect("in-memory sink accepts output");
    String::from_utf8(sink).expect("output is UTF-8")
}

fn record_mcp_x() -> JsonValue {
    object(&[("id", text("mcp_x"))])
}

struct FailingSink;

impl Write for FailingSink {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("sink down"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn s7_propose_stdio_flags_parsed() {
    let args = propose_args(&base_propose());
    assert_eq!(args.project, "p");
    assert_eq!(args.actor, "human:o");
    assert_eq!(args.name, "search");
    assert_eq!(args.purpose, "find documents");
    assert!(matches!(args.transport, ServerTransport::Stdio));
    assert_eq!(
        args.command.as_deref(),
        Some("/usr/local/bin/search-server")
    );
    assert_eq!(args.args, vec!["run", "/work"]);
    assert_eq!(args.env_names, vec!["SEARCH_API_KEY"]);
    assert_eq!(args.tools, vec!["search", "read"]);
    assert!(matches!(args.lang, Language::En));
    assert_eq!(args.url, None);
}

#[test]
fn s7_propose_transport_values() {
    let stdio = propose_args(&base_propose());
    assert!(matches!(stdio.transport, ServerTransport::Stdio));
    assert_eq!(
        stdio.command.as_deref(),
        Some("/usr/local/bin/search-server")
    );

    let http = propose_args(&[
        "propose",
        "--project",
        "p",
        "--actor",
        "human:o",
        "--name",
        "hook",
        "--purpose",
        "x",
        "--transport",
        "http",
        "--url",
        "https://example.com/hook",
    ]);
    assert!(matches!(http.transport, ServerTransport::Http));
    assert_eq!(http.url.as_deref(), Some("https://example.com/hook"));
    assert_eq!(http.command, None);

    let sse = propose_args(&[
        "propose",
        "--project",
        "p",
        "--actor",
        "human:o",
        "--name",
        "events",
        "--purpose",
        "x",
        "--transport",
        "sse",
        "--url",
        "http://localhost:8080/e",
    ]);
    assert!(matches!(sse.transport, ServerTransport::Sse));
    assert_eq!(sse.url.as_deref(), Some("http://localhost:8080/e"));
    assert_eq!(sse.command, None);
}

#[test]
fn s7_propose_network_defaults_to_none_and_full_is_explicit() {
    assert!(!propose_args(&base_propose()).network);
    assert!(propose_args(&with_pair(base_propose(), "--network", "full")).network);
    assert!(!propose_args(&with_pair(base_propose(), "--network", "none")).network);
    let error = parse_err(&with_pair(base_propose(), "--network", "sometimes"));
    assert_eq!(
        usage_of(&error),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("--network must be full or none")
        )
    );
}

#[test]
fn s7_propose_project_access_is_none_read_or_write() {
    use wefton_feature_ports::intake::ProjectAccess;
    let access =
        |value| propose_args(&with_pair(base_propose(), "--project-access", value)).project_access;
    assert_eq!(
        propose_args(&base_propose()).project_access,
        ProjectAccess::None
    );
    assert_eq!(access("none"), ProjectAccess::None);
    assert_eq!(access("read"), ProjectAccess::Read);
    assert_eq!(access("write"), ProjectAccess::Write);
    let error = parse_err(&with_pair(base_propose(), "--project-access", "all"));
    assert!(
        usage_of(&error).1.contains("must be none, read or write")
            || usage_of(&error).2.contains("must be none, read or write"),
        "{error:?}"
    );
}

#[test]
fn s7_propose_unknown_transport_rejected() {
    let list = without_flag(base_propose(), "--transport");
    let list = with_pair(list, "--transport", "carrier");
    let error = parse_err(&list);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(USAGE.to_string()))
    );
    assert!(
        error.message.contains("--transport"),
        "message: {}",
        error.message
    );
}

#[test]
fn s7_propose_missing_required_flag() {
    let message = "mcp-server propose needs --project, --actor, --name, --purpose and --transport";
    for flag in ["--project", "--actor", "--name", "--purpose", "--transport"] {
        let error = parse_err(&without_flag(base_propose(), flag));
        assert_eq!(
            usage_of(&error),
            (
                ErrorCode::InvalidInput,
                USAGE.to_string(),
                String::from(message)
            )
        );
    }
}

#[test]
fn s7_propose_repeated_singleton_refused_repeatable_kept() {
    // Only arg, env and tool repeat on propose; every other option
    // takes one value, like on every command.
    for flag in ["--project", "--actor", "--name", "--purpose", "--transport"] {
        let mut argv = base_propose();
        argv.push(flag);
        argv.push("again");
        let error = parse_err(&argv);
        assert!(
            error.message.contains("takes one value"),
            "{flag}: {}",
            error.message
        );
    }
    let mut argv = base_propose();
    argv.extend(["--tool", "a", "--tool", "b"]);
    let args = propose_args(&argv);
    assert_eq!(
        args.tools,
        vec![
            "search".to_string(),
            "read".to_string(),
            "a".to_string(),
            "b".to_string()
        ]
    );
}

#[test]
fn s7_propose_lang_default_and_values() {
    let default = propose_args(&base_propose());
    assert!(matches!(default.lang, Language::En));
    let zh = propose_args(&with_pair(base_propose(), "--lang", "zh-TW"));
    assert!(matches!(zh.lang, Language::ZhTw));
}

#[test]
fn s7_propose_lang_other_rejected() {
    let error = parse_err(&with_pair(base_propose(), "--lang", "fr"));
    assert_eq!(
        usage_of(&error),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("mcp-server propose needs --lang en or --lang zh-TW")
        )
    );
}

#[test]
fn s7_propose_env_assignment_rejected_without_echo() {
    let list = without_flag(base_propose(), "--env");
    let list = with_pair(list, "--env", "API_KEY=hunter2");
    let error = parse_err(&list);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        !error.message.contains("hunter2"),
        "message: {}",
        error.message
    );
    assert!(!format!("{:?}", error.details).contains("hunter2"));
}

#[test]
fn s7_propose_arg_equals_form_keeps_leading_dashes() {
    let mut equals = base_propose();
    let arg_index = equals
        .iter()
        .position(|word| *word == "--arg")
        .expect("--arg present");
    equals[arg_index] = "--arg=--root";
    equals.remove(arg_index + 1);
    let args = propose_args(&equals);
    assert_eq!(args.args, vec!["--root", "/work"]);

    let mut space = base_propose();
    let arg_index = space
        .iter()
        .position(|word| *word == "--arg")
        .expect("--arg present");
    space[arg_index + 1] = "--root";
    let error = parse_err(&space);
    assert_eq!(
        usage_of(&error),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("option --arg needs a value")
        )
    );
}

#[test]
fn s7_decide_maps_flag_to_state() {
    let approved = decide_args(&["decide", "mcp_x", "--principal", "human:o", "--approve"]);
    assert_eq!(approved.id, "mcp_x");
    assert_eq!(approved.principal, "human:o");
    assert!(matches!(approved.decision, IntakeState::Approved));
    assert_eq!(approved.rationale, None);
    assert!(matches!(approved.lang, Language::En));

    let denied = decide_args(&[
        "decide",
        "mcp_x",
        "--principal",
        "human:o",
        "--deny",
        "--rationale",
        "no need",
        "--lang",
        "zh-TW",
    ]);
    assert!(matches!(denied.decision, IntakeState::Denied));
    assert_eq!(denied.rationale.as_deref(), Some("no need"));
    assert!(matches!(denied.lang, Language::ZhTw));
}

#[test]
fn s7_decide_both_flags_refused() {
    let error = parse_err(&[
        "decide",
        "mcp_x",
        "--principal",
        "human:o",
        "--approve",
        "--deny",
    ]);
    assert_eq!(
        usage_of(&error),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("mcp-server decide needs exactly one of --approve or --deny")
        )
    );
}

#[test]
fn s7_decide_neither_flag_refused() {
    let error = parse_err(&["decide", "mcp_x", "--principal", "human:o"]);
    assert_eq!(
        usage_of(&error),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("mcp-server decide needs exactly one of --approve or --deny")
        )
    );
}

#[test]
fn s7_decide_missing_id_or_principal() {
    let no_id = parse_err(&["decide", "--principal", "human:o", "--approve"]);
    assert_eq!(no_id.code, ErrorCode::InvalidInput);
    assert!(
        no_id
            .message
            .starts_with("missing argument: mcp-server decide <id>"),
        "message: {}",
        no_id.message
    );
    let no_principal = parse_err(&["decide", "mcp_x", "--approve"]);
    assert_eq!(
        usage_of(&no_principal),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("mcp-server decide needs --principal human:<name>|agent:<leader>")
        )
    );
}

#[test]
fn s7_revoke_replay_list_parse() {
    let revoke = revoke_args(&[
        "revoke",
        "mcp_x",
        "--principal",
        "human:o",
        "--rationale",
        "r",
    ]);
    assert_eq!(revoke.id, "mcp_x");
    assert_eq!(revoke.principal, "human:o");
    assert_eq!(revoke.rationale.as_deref(), Some("r"));
    assert!(matches!(revoke.lang, Language::En));

    let replay = replay_args(&["replay", "--project", "p", "--actor", "human:o"]);
    assert_eq!(replay.project, "p");
    assert_eq!(replay.actor, "human:o");
    assert!(matches!(replay.lang, Language::En));

    let list = list_args(&["list", "--project", "p"]);
    assert_eq!(list.project, "p");
}

#[test]
fn s7_revoke_replay_missing_required() {
    let revoke = parse_err(&["revoke", "mcp_x"]);
    assert_eq!(
        usage_of(&revoke),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("mcp-server revoke needs --principal human:<name>|agent:<leader>")
        )
    );
    let replay = parse_err(&["replay", "--project", "p"]);
    assert_eq!(
        usage_of(&replay),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from(
                "mcp-server replay needs --project and --actor human:<name>|agent:<leader>"
            )
        )
    );
    let list = parse_err(&["list"]);
    assert_eq!(
        usage_of(&list),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("mcp-server list needs --project")
        )
    );
}

#[test]
fn s7_list_rejects_lang() {
    let error = parse_err(&["list", "--project", "p", "--lang", "en"]);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.starts_with("unknown option --lang"),
        "message: {}",
        error.message
    );
    assert!(!error.message.contains("needs --lang en or --lang zh-TW"));
}

#[test]
fn s7_unknown_subcommand_lists_five() {
    let error = parse_err(&["frobnicate"]);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.starts_with(
            "unknown mcp-server subcommand: frobnicate; valid subcommands: propose, decide, revoke, replay, list"
        ),
        "message: {}",
        error.message
    );
}

#[test]
fn s7_global_data_dir_accepted_by_parser() {
    let spaced = list_args(&["list", "--project", "p", "--data-dir", "/d"]);
    assert_eq!(spaced.project, "p");
    let equals = list_args(&["list", "--project", "p", "--data-dir=/d"]);
    assert_eq!(equals.project, "p");
    let issue = issue_ok(&[
        "issue",
        "--project",
        "p",
        "--agent",
        "worker",
        "--data-dir=/d",
    ]);
    assert_eq!(issue.project, "p");
    assert_eq!(issue.agent, "worker");
    assert_eq!(issue.ttl, 3600);
}

#[test]
fn s8_issue_defaults_ttl_3600() {
    let args = issue_ok(&["issue", "--project", "p", "--agent", "worker"]);
    assert_eq!(args.project, "p");
    assert_eq!(args.agent, "worker");
    assert_eq!(args.ttl, 3600);
}

#[test]
fn s8_issue_ttl_bounds_accepted() {
    assert_eq!(
        issue_ok(&["issue", "--project", "p", "--agent", "w", "--ttl", "1"]).ttl,
        1
    );
    assert_eq!(
        issue_ok(&["issue", "--project", "p", "--agent", "w", "--ttl", "86400"]).ttl,
        86400
    );
}

#[test]
fn s8_issue_ttl_out_of_range_rejected() {
    let zero = issue_err(&["issue", "--project", "p", "--agent", "w", "--ttl", "0"]);
    assert_eq!(
        usage_of(&zero),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("--ttl must be an integer from 1 to 86400")
        )
    );
    let high = issue_err(&["issue", "--project", "p", "--agent", "w", "--ttl", "86401"]);
    assert_eq!(
        usage_of(&high),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from("--ttl must be an integer from 1 to 86400")
        )
    );
}

#[test]
fn s8_issue_ttl_not_integer_rejected() {
    for raw in ["abc", "1.5", "-5", ""] {
        let error = issue_err(&["issue", "--project", "p", "--agent", "w", "--ttl", raw]);
        assert_eq!(
            usage_of(&error),
            (
                ErrorCode::InvalidInput,
                USAGE.to_string(),
                String::from(&format!("invalid --ttl: {raw}"))
            )
        );
    }
}

#[test]
fn s8_issue_missing_project_or_agent() {
    let message = "agent-token issue needs --project and --agent";
    assert_eq!(
        usage_of(&issue_err(&["issue", "--project", "p"])),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from(message)
        )
    );
    assert_eq!(
        usage_of(&issue_err(&["issue", "--agent", "worker"])),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from(message)
        )
    );
}

#[test]
fn s8_issue_unknown_subcommand() {
    let error = issue_err(&["revoke", "--project", "p", "--agent", "w"]);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error
            .message
            .starts_with("unknown agent-token subcommand: revoke; valid subcommands: issue"),
        "message: {}",
        error.message
    );
}

#[test]
fn s7_emit_mcp_output_confirmation_then_json() {
    let out = emit(
        Some("MCP server proposal mcp_x recorded"),
        &record_mcp_x(),
        &held_value_registry(),
    );
    assert_eq!(
        out,
        "MCP server proposal mcp_x recorded\n{\n  \"id\": \"mcp_x\"\n}\n"
    );
}

#[test]
fn s7_emit_mcp_output_list_has_no_confirmation() {
    let out = emit(None, &record_mcp_x(), &held_value_registry());
    assert_eq!(out, "{\n  \"id\": \"mcp_x\"\n}\n");
}

#[test]
fn s7_emit_mcp_output_scrubs_structured_value() {
    let record = object(&[("purpose", text("old note password=\"s3cr3t-value-9\" done"))]);
    let out = emit(None, &record, &held_value_registry());
    assert!(!out.contains("s3cr3t-value-9"), "output: {out}");
    assert!(out.contains("***"), "output: {out}");
    assert_eq!(out, "{\n  \"purpose\": \"old note password=*** done\"\n}\n");
}

#[test]
fn s7_emit_mcp_output_masks_held_value_by_value() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "zq-held-9");
    let record = object(&[("note", text("value zq-held-9 here"))]);
    let out = emit(None, &record, &held);
    assert!(!out.contains("zq-held-9"), "output: {out}");
    assert_eq!(out, "{\n  \"note\": \"value *** here\"\n}\n");
}

#[test]
fn s7_emit_mcp_output_sink_error_propagates() {
    let error = match emit_mcp_output(
        None,
        &record_mcp_x(),
        &held_value_registry(),
        &mut FailingSink,
    ) {
        Ok(()) => panic!("a failing sink must not report success"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "sink down");
}

#[test]
fn s8_emit_agent_token_bare_token_only() {
    let mut sink: Vec<u8> = Vec::new();
    emit_agent_token("v1.abc.def", &mut sink).expect("in-memory sink accepts output");
    assert_eq!(sink, b"v1.abc.def\n".to_vec());
}

#[test]
fn mcp_unknown_subcommand_cases() {
    for (name, word, message) in [
        (
            "edge_mcp_argv_empty_word",
            Some(""),
            "unknown mcp-server subcommand: ; valid subcommands: propose, decide, revoke, replay, list",
        ),
        (
            "edge_mcp_argv_empty_list",
            None,
            "unknown mcp-server subcommand: (none); valid subcommands: propose, decide, revoke, replay, list",
        ),
        (
            "edge_mcp_argv_whitespace_word",
            Some("   "),
            "unknown mcp-server subcommand:    ; valid subcommands: propose, decide, revoke, replay, list; closest spelling: list",
        ),
        (
            "edge_mcp_argv_negative_word",
            Some("-1"),
            "unknown mcp-server subcommand: -1; valid subcommands: propose, decide, revoke, replay, list; closest spelling: list",
        ),
        (
            "edge_mcp_argv_non_ascii_subcommand",
            Some("提案"),
            "unknown mcp-server subcommand: 提案; valid subcommands: propose, decide, revoke, replay, list; closest spelling: list",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let argv: Vec<&str> = match word {
            Some(single) => vec![single],
            None => Vec::new(),
        };
        let error = parse_err(&argv);
        assert_eq!(
            usage_of(&error),
            (
                ErrorCode::InvalidInput,
                USAGE.to_string(),
                String::from(message),
            ),
            "{name}"
        );
    }
}

#[test]
fn edge_mcp_argv_unknown_flag() {
    let list = with_pair(base_propose(), "--frob", "x");
    let error = parse_err(&list);
    assert_eq!(
        usage_of(&error),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from(
                "unknown option --frob; accepted flags: --data-dir, --project, --actor, --name, --purpose, --transport, --command, --arg, --url, --env, --tool, --network, --project-access, --lang / 未知選項 --frob；可接受的旗標：--data-dir, --project, --actor, --name, --purpose, --transport, --command, --arg, --url, --env, --tool, --network, --project-access, --lang"
            )
        )
    );
}

#[test]
fn edge_mcp_argv_flag_as_subcommand() {
    let error = parse_err(&["--project", "p"]);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.starts_with("unknown mcp-server subcommand: --project; valid subcommands: propose, decide, revoke, replay, list"),
        "message: {}",
        error.message
    );
}

#[test]
fn edge_mcp_propose_repeated_tool_kept() {
    let list = with_pair(base_propose(), "--tool", "search");
    let args = propose_args(&list);
    assert_eq!(args.tools, vec!["search", "read", "search"]);
}

#[test]
fn issue_unknown_subcommand_cases() {
    for (name, word, message) in [
        (
            "edge_issue_argv_empty_word",
            Some(""),
            "unknown agent-token subcommand: ; valid subcommands: issue",
        ),
        (
            "edge_issue_argv_empty_list",
            None,
            "unknown agent-token subcommand: (none); valid subcommands: issue",
        ),
        (
            "edge_issue_argv_whitespace_word",
            Some("  "),
            "unknown agent-token subcommand:   ; valid subcommands: issue; closest spelling: issue",
        ),
        (
            "edge_issue_argv_negative_word",
            Some("-1"),
            "unknown agent-token subcommand: -1; valid subcommands: issue; closest spelling: issue",
        ),
        (
            "edge_issue_argv_non_ascii_subcommand",
            Some("发行"),
            "unknown agent-token subcommand: 发行; valid subcommands: issue; closest spelling: issue",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let argv: Vec<&str> = match word {
            Some(single) => vec![single],
            None => Vec::new(),
        };
        let error = issue_err(&argv);
        assert_eq!(
            usage_of(&error),
            (
                ErrorCode::InvalidInput,
                USAGE.to_string(),
                String::from(message),
            ),
            "{name}"
        );
    }
}

#[test]
fn edge_issue_argv_unknown_flag() {
    let list = with_pair(base_issue(), "--frob", "x");
    let error = issue_err(&list);
    assert_eq!(
        usage_of(&error),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from(
                "unknown option --frob; accepted flags: --data-dir, --project, --agent, --ttl / 未知選項 --frob；可接受的旗標：--data-dir, --project, --agent, --ttl"
            )
        )
    );
}

#[test]
fn edge_issue_argv_flag_as_subcommand() {
    let error = issue_err(&["--project", "p"]);
    assert_eq!(
        usage_of(&error),
        (
            ErrorCode::InvalidInput,
            USAGE.to_string(),
            String::from(
                "unknown agent-token subcommand: --project; valid subcommands: issue; closest spelling: issue"
            )
        )
    );
}

#[test]
fn edge_issue_argv_duplicate_project_refused() {
    // A singleton given twice is refused, like on every
    // command; a token is for one project, so last-wins would smuggle.
    let list = with_pair(base_issue(), "--project", "q");
    let error = issue_err(&list);
    assert!(
        error.message.contains("--project takes one value"),
        "{}",
        error.message
    );
}

#[test]
fn issue_ttl_rejected_cases() {
    for (name, ttl, message) in [
        ("edge_issue_ttl_empty_text", "", "invalid --ttl: "),
        ("edge_issue_ttl_whitespace_text", "  ", "invalid --ttl:   "),
        (
            "edge_issue_ttl_zero",
            "0",
            "--ttl must be an integer from 1 to 86400",
        ),
        (
            "edge_issue_ttl_86401_rejected",
            "86401",
            "--ttl must be an integer from 1 to 86400",
        ),
        ("edge_issue_ttl_negative_text", "-5", "invalid --ttl: -5"),
        (
            "edge_issue_ttl_fullwidth_digits",
            "３６００",
            "invalid --ttl: ３６００",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let error = issue_err(&["issue", "--project", "p", "--agent", "w", "--ttl", ttl]);
        assert_eq!(
            usage_of(&error),
            (
                ErrorCode::InvalidInput,
                USAGE.to_string(),
                String::from(message),
            ),
            "{name}"
        );
    }
}

#[test]
fn edge_issue_ttl_absent_default() {
    assert_eq!(
        issue_ok(&["issue", "--project", "p", "--agent", "w"]).ttl,
        3600
    );
}

#[test]
fn issue_ttl_accepted_cases() {
    for (name, ttl, expected) in [
        ("edge_issue_ttl_two_accepted", "2", 2),
        ("edge_issue_ttl_86399_accepted", "86399", 86399),
        ("edge_issue_ttl_86400_accepted", "86400", 86400),
        ("edge_issue_ttl_600_accepted", "600", 600),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        assert_eq!(
            issue_ok(&["issue", "--project", "p", "--agent", "w", "--ttl", ttl]).ttl,
            expected,
            "{name}"
        );
    }
}

#[test]
fn edge_issue_ttl_duplicate_refused() {
    // A singleton given twice is refused, like on every
    // command; a token carries one ttl, so last-wins would smuggle.
    let list = with_pair(base_issue(), "--ttl", "600");
    let list = with_pair(list, "--ttl", "900");
    let error = issue_err(&list);
    assert!(
        error.message.contains("--ttl takes one value"),
        "{}",
        error.message
    );
}

#[test]
fn edge_emit_confirmation_empty_text() {
    let out = emit(Some(""), &record_mcp_x(), &held_value_registry());
    assert_eq!(out, "\n{\n  \"id\": \"mcp_x\"\n}\n");
}

#[test]
fn edge_emit_confirmation_whitespace() {
    let out = emit(Some("   "), &record_mcp_x(), &held_value_registry());
    assert_eq!(out, "   \n{\n  \"id\": \"mcp_x\"\n}\n");
}

#[test]
fn edge_emit_confirmation_negative_text() {
    let out = emit(Some("-1 recorded"), &record_mcp_x(), &held_value_registry());
    assert_eq!(out, "-1 recorded\n{\n  \"id\": \"mcp_x\"\n}\n");
}

#[test]
fn edge_emit_confirmation_non_ascii() {
    let out = emit(
        Some("提案 mcp_x 已記錄"),
        &record_mcp_x(),
        &held_value_registry(),
    );
    assert_eq!(out, "提案 mcp_x 已記錄\n{\n  \"id\": \"mcp_x\"\n}\n");
}

#[test]
fn edge_emit_record_empty_string() {
    assert_eq!(emit(None, &text(""), &held_value_registry()), "\"\"\n");
}

#[test]
fn edge_emit_record_empty_object() {
    assert_eq!(emit(None, &object(&[]), &held_value_registry()), "{}\n");
}

#[test]
fn edge_emit_record_whitespace_string() {
    assert_eq!(
        emit(None, &text("   "), &held_value_registry()),
        "\"   \"\n"
    );
}

#[test]
fn edge_emit_record_zero() {
    let zero = JsonValue::Number(JsonNumber::Unsigned(0));
    assert_eq!(emit(None, &zero, &held_value_registry()), "0\n");
}

#[test]
fn edge_emit_record_null() {
    assert_eq!(
        emit(None, &JsonValue::Null, &held_value_registry()),
        "null\n"
    );
}

#[test]
fn edge_emit_record_extra_key() {
    let record = object(&[("id", text("mcp_x")), ("zz", JsonValue::Bool(true))]);
    assert_eq!(
        emit(None, &record, &held_value_registry()),
        "{\n  \"id\": \"mcp_x\",\n  \"zz\": true\n}\n"
    );
}

#[test]
fn edge_emit_record_negative_number() {
    let minus = JsonValue::Number(JsonNumber::Signed(-7));
    assert_eq!(emit(None, &minus, &held_value_registry()), "-7\n");
}

#[test]
fn edge_emit_record_array_shape() {
    let array = JsonValue::Array(vec![JsonValue::Bool(true), JsonValue::Null]);
    assert_eq!(
        emit(None, &array, &held_value_registry()),
        "[\n  true,\n  null\n]\n"
    );
}

#[test]
fn edge_emit_record_non_ascii() {
    assert_eq!(
        emit(None, &text("中文 ✓"), &held_value_registry()),
        "\"中文 ✓\"\n"
    );
}

#[test]
fn edge_emit_record_duplicate_elements() {
    let array = JsonValue::Array(vec![
        JsonValue::Number(JsonNumber::Unsigned(1)),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    ]);
    assert_eq!(
        emit(None, &array, &held_value_registry()),
        "[\n  1,\n  1\n]\n"
    );
}

#[test]
fn edge_emit_held_whitespace_value() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "   ");
    let record = text("a   b");
    assert_eq!(emit(None, &record, &held), "\"a***b\"\n");
}

#[test]
fn edge_emit_held_value_absent() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "zq-held-9");
    let record = text("other text");
    assert_eq!(emit(None, &record, &held), "\"other text\"\n");
}

#[test]
fn edge_emit_held_non_ascii_value() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "秘密-9");
    assert_eq!(emit(None, &text("值 秘密-9 完"), &held), "\"值 *** 完\"\n");
}

#[test]
fn edge_emit_held_duplicate_registration() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "zq-held-9");
    register_held_value(&mut held, "zq-held-9");
    assert_eq!(emit(None, &text("zq-held-9 x"), &held), "\"*** x\"\n");
}

#[test]
fn edge_emit_held_empty_registry() {
    let record = text("zq-held-9 x");
    assert_eq!(
        emit(None, &record, &held_value_registry()),
        "\"zq-held-9 x\"\n"
    );
}

#[test]
fn edge_emit_held_empty_value() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "");
    assert_eq!(emit(None, &text("abc"), &held), "\"abc\"\n");
}

#[test]
fn edge_emit_mcp_output_stdout_vec() {
    let mut sink: Vec<u8> = Vec::new();
    emit_mcp_output(None, &record_mcp_x(), &held_value_registry(), &mut sink)
        .expect("in-memory sink accepts output");
    assert_eq!(sink, b"{\n  \"id\": \"mcp_x\"\n}\n".to_vec());
}

#[test]
fn edge_emit_token_empty() {
    let mut sink: Vec<u8> = Vec::new();
    emit_agent_token("", &mut sink).expect("in-memory sink accepts output");
    assert_eq!(sink, b"\n".to_vec());
}

#[test]
fn edge_emit_token_whitespace() {
    let mut sink: Vec<u8> = Vec::new();
    emit_agent_token("   ", &mut sink).expect("in-memory sink accepts output");
    assert_eq!(sink, b"   \n".to_vec());
}

#[test]
fn edge_emit_token_negative_text() {
    let mut sink: Vec<u8> = Vec::new();
    emit_agent_token("-1", &mut sink).expect("in-memory sink accepts output");
    assert_eq!(sink, b"-1\n".to_vec());
}

#[test]
fn edge_emit_token_unexpected_shape() {
    let mut sink: Vec<u8> = Vec::new();
    emit_agent_token("not-a-token", &mut sink).expect("in-memory sink accepts output");
    assert_eq!(sink, b"not-a-token\n".to_vec());
}

#[test]
fn edge_emit_token_non_ascii() {
    let mut sink: Vec<u8> = Vec::new();
    emit_agent_token("令牌", &mut sink).expect("in-memory sink accepts output");
    assert_eq!(sink, "令牌\n".as_bytes().to_vec());
}

#[test]
fn json_flag_accepted_on_mcp_list() {
    let command = parse_ok(&["list", "--project", "p", "--json"]);
    assert!(matches!(command, McpCommand::List(_)));
}

#[test]
fn edge_emit_agent_token_stdout_vec() {
    let mut sink: Vec<u8> = Vec::new();
    emit_agent_token("v1.abc.def", &mut sink).expect("in-memory sink accepts output");
    assert_eq!(sink, b"v1.abc.def\n".to_vec());
}

#[test]
fn edge_emit_agent_token_sink_refuses() {
    let error = match emit_agent_token("v1.abc.def", &mut FailingSink) {
        Ok(()) => panic!("a failing sink must not report success"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "sink down");
}
