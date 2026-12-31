//! ACCEPTANCE:
use wefton_feature_ports::commands::{CommandRegistry as _, GlobalContext};

fn unused_handler() -> wefton_cli::command_registry::OutputHandler {
    |_, _, _| unreachable!("unused in this acceptance session")
}

fn version_ok(
    _argv: &[String],
    _context: &GlobalContext,
    stdout: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    writeln!(stdout, "version-ok").unwrap();
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn installed_registry(
    data_dir: &std::path::Path,
) -> wefton_cli::command_registry::RegisteredCommands {
    let context = GlobalContext {
        data_dir: data_dir.to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.into(),
    };
    let handlers = wefton::installed_command_handlers(unused_handler(), unused_handler());
    wefton_cli::compose::installed_command_registry(context, version_ok, &handlers).unwrap()
}

fn drive_session(
    registry: &wefton_cli::command_registry::RegisteredCommands,
    config: &wefton_cli::mcp_stdio::McpSessionConfig,
    lines: &[&str],
) -> Vec<serde_json::Value> {
    let context = registry.global_context();
    let input = lines.join("\n") + "\n";
    let mut reader = std::io::BufReader::new(input.as_bytes());
    let mut output = Vec::new();
    wefton_cli::mcp_stdio::run_loop(
        &mut reader,
        &mut output,
        registry,
        &|_| Ok(context.clone()),
        config,
    )
    .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn audit_records(path: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn stdio_pipe_session_lists_the_cli_table_and_caps_calls_with_audit() {
    let temp = tempfile::tempdir().unwrap();
    let audit = temp.path().join(wefton_cli::mcp_stdio::MCP_AUDIT_FILE);
    let registry = installed_registry(temp.path());
    let config = wefton_cli::mcp_stdio::McpSessionConfig {
        max_tool_calls: 2,
        audit_path: Some(audit.clone()),
        lang: wefton_cli::cli_output::Language::En,
        ..wefton_cli::mcp_stdio::McpSessionConfig::legacy()
    };
    let frames = drive_session(
        &registry,
        &config,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"version","arguments":{"args":[]}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"version","arguments":{"args":[]}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"version","arguments":{"args":[]}}}"#,
        ],
    );
    assert_eq!(frames.len(), 5, "{frames:?}");
    assert_eq!(frames[0]["result"]["serverInfo"]["name"], "wefton");
    // (1) MCP derives its offered tools from the CLI command table.
    let mut expected: Vec<String> = registry
        .commands()
        .iter()
        .filter(|spec| spec.group != "update")
        .filter_map(|spec| spec.group.split_whitespace().next().map(str::to_owned))
        .collect();
    expected.sort();
    let mut actual: Vec<String> = frames[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    actual.sort();
    assert_eq!(actual, expected);
    // (3) the plain-pipe session completes a call; (2) the third call is refused.
    assert_eq!(frames[2]["result"]["isError"], false, "{frames:?}");
    assert_eq!(frames[2]["result"]["content"][0]["text"], "version-ok\n");
    assert_eq!(frames[3]["result"]["isError"], false, "{frames:?}");
    assert_eq!(frames[4]["result"]["isError"], true, "{frames:?}");
    let refusal: serde_json::Value =
        serde_json::from_str(frames[4]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(refusal["code"], wefton_cli::mcp_stdio::CALL_CAP_REASON);
    assert_eq!(refusal["limit"], 2);
    // Each call and the refusal appear in the audit exactly once.
    let records = audit_records(&audit);
    assert_eq!(records.len(), 3, "{records:?}");
    assert_eq!(
        records
            .iter()
            .map(|r| (
                r["seq"].as_u64().unwrap(),
                r["tool"].as_str().unwrap().to_owned(),
                r["outcome"].as_str().unwrap().to_owned()
            ))
            .collect::<Vec<_>>(),
        vec![
            (1, "version".to_owned(), "success".to_owned()),
            (2, "version".to_owned(), "success".to_owned()),
            (3, "version".to_owned(), "refused".to_owned()),
        ]
    );
    assert_eq!(records[2]["reason"], wefton_cli::mcp_stdio::CALL_CAP_REASON);
}

#[test]
fn cap_refusal_text_is_zh_tw_when_the_session_language_is_zh_tw() {
    let temp = tempfile::tempdir().unwrap();
    let audit = temp.path().join(wefton_cli::mcp_stdio::MCP_AUDIT_FILE);
    let registry = installed_registry(temp.path());
    let config = wefton_cli::mcp_stdio::McpSessionConfig {
        max_tool_calls: 0,
        audit_path: Some(audit.clone()),
        lang: wefton_cli::cli_output::Language::ZhTw,
        ..wefton_cli::mcp_stdio::McpSessionConfig::legacy()
    };
    let frames = drive_session(
        &registry,
        &config,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"version","arguments":{"args":[]}}}"#,
        ],
    );
    let refusal: serde_json::Value =
        serde_json::from_str(frames[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(refusal["code"], wefton_cli::mcp_stdio::CALL_CAP_REASON);
    let message = refusal["message"].as_str().unwrap();
    assert!(message.contains("超過上限"), "{message}");
    assert!(!message.contains("cap exceeded"), "{message}");
    let records = audit_records(&audit);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["outcome"], "refused");
}

#[cfg(target_os = "linux")]
#[test]
fn installed_binary_over_a_stdio_pipe_enforces_the_env_cap_and_audits_in_the_data_dir() {
    use crate::harness::mcp_cmd::*;
    use std::io::{BufReader, Write};
    use std::process::Stdio;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    let expected_version = installed_stdout(&["version", "--json"], &root, &data);
    let mut child = isolated_command(&root, &data)
        .args([
            "mcp",
            "--mcp-surface",
            "legacy",
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .env("WEFTON_MCP_MAX_CALLS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn wefton mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for line in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"version","arguments":{"args":["--json"]}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"version","arguments":{"args":["--json"]}}}"#,
    ] {
        writeln!(stdin, "{line}").unwrap();
    }
    let frames = reply_lines(&mut stdout, 4);
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "mcp server exits 0 at EOF: {status:?}");
    assert_eq!(frames[0]["result"]["serverInfo"]["name"], "wefton");
    // The served tool table uses the installed CLI command table.
    let registry = installed_registry(&data);
    let mut expected: Vec<String> = registry
        .commands()
        .iter()
        .filter(|spec| spec.group != "update")
        .filter_map(|spec| spec.group.split_whitespace().next().map(str::to_owned))
        .collect();
    expected.sort();
    let mut actual: Vec<String> = frames[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    actual.sort();
    assert_eq!(actual, expected);
    assert_eq!(frames[2]["result"]["isError"], false, "{frames:?}");
    assert_eq!(
        frames[2]["result"]["content"][0]["text"].as_str().unwrap(),
        expected_version
    );
    assert_eq!(frames[3]["result"]["isError"], true, "{frames:?}");
    let refusal: serde_json::Value =
        serde_json::from_str(frames[3]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(refusal["code"], wefton_cli::mcp_stdio::CALL_CAP_REASON);
    let records = audit_records(&data.join(wefton_cli::mcp_stdio::MCP_AUDIT_FILE));
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!(records[0]["outcome"], "success");
    assert_eq!(records[1]["outcome"], "refused");
    assert_eq!(records[1]["reason"], wefton_cli::mcp_stdio::CALL_CAP_REASON);
}
