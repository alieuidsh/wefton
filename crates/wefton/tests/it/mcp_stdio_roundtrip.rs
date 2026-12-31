#[cfg(target_os = "linux")]
use crate::harness::mcp_cmd::*;
#[cfg(target_os = "linux")]
use std::io::{BufReader, Write};
#[cfg(target_os = "linux")]
use std::process::Stdio;
#[cfg(target_os = "linux")]
use wefton_feature_ports::commands::CommandRegistry;

#[cfg(target_os = "linux")]
fn data_root(label: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(label)
        .tempdir()
        .expect("mcp acceptance temp dir")
}

#[cfg(target_os = "linux")]
#[test]
fn mcp_stdio_round_trip_through_the_installed_binary() {
    let temp = data_root("wefton mcp ");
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn wefton mcp");
    let mut stdin = child.stdin.take().expect("mcp stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("mcp stdout"));
    let mut request = |id: &str, method: &str, params: &str| {
        writeln!(
            stdin,
            "{{\"jsonrpc\": \"2.0\", \"id\": {id}, \"method\": \"{method}\", \"params\": {params}}}"
        )
        .expect("write mcp request")
    };
    request("1", "initialize", "{\"protocolVersion\": \"2024-11-05\"}");
    request("2", "tools/list", "{}");
    request(
        "3",
        "tools/call",
        "{\"name\": \"version\", \"arguments\": {\"args\": [\"--json\"]}}",
    );
    request(
        "4",
        "tools/call",
        "{\"name\": \"version\", \"arguments\": {\"args\": [\"--bogus\"]}}",
    );
    request(
        "5",
        "tools/call",
        "{\"name\": \"no-such-tool\", \"arguments\": {}}",
    );
    // The same version call with typed arguments, and the
    // leader guide as a tool.
    request(
        "6",
        "tools/call",
        "{\"name\": \"version\", \"arguments\": {\"json\": true}}",
    );
    request(
        "7",
        "tools/call",
        "{\"name\": \"guide\", \"arguments\": {}}",
    );
    request(
        "8",
        "tools/call",
        "{\"name\": \"update\", \"arguments\": {\"args\": [\"--check\"]}}",
    );
    writeln!(
        stdin,
        "{{\"jsonrpc\": \"2.0\", \"method\": \"notifications/initialized\", \"params\": {{}}}}"
    )
    .expect("write mcp notification");
    let frames = reply_lines(&mut stdout, 8);
    drop(stdin);
    let status = child.wait().expect("wait for wefton mcp");
    assert!(status.success(), "mcp server exits 0 at EOF: {status:?}");

    assert_eq!(frames[0]["id"], 1);
    assert_eq!(frames[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(frames[0]["result"]["serverInfo"]["name"], "wefton");
    assert_eq!(
        frames[0]["result"]["capabilities"],
        serde_json::json!({"tools": {}})
    );
    // Initialize carries the leader guide as instructions.
    assert_eq!(
        frames[0]["result"]["instructions"].as_str().unwrap(),
        wefton_cli::help_detail::leader_guide_text()
    );

    let unused: wefton_cli::command_registry::OutputHandler = |_, _, _| unreachable!();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: std::path::PathBuf::new(),
        data_source: "none".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let handlers = wefton::installed_command_handlers(unused, unused);
    let registry =
        wefton_cli::compose::installed_command_registry(context, unused, &handlers).unwrap();
    let mut expected: Vec<String> = registry
        .commands()
        .iter()
        .filter(|spec| spec.group != "update")
        .map(|spec| {
            spec.group
                .split_whitespace()
                .next()
                .unwrap_or(spec.group.as_str())
                .to_owned()
        })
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

    assert_eq!(frames[2]["id"], 3);
    assert_eq!(frames[2]["result"]["isError"], false);
    assert_eq!(
        frames[2]["result"]["content"][0]["text"].as_str().unwrap(),
        expected_version
    );

    assert_eq!(frames[3]["id"], 4);
    assert_eq!(frames[3]["result"]["isError"], true);
    assert!(
        frames[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown option")
    );

    assert_eq!(frames[4]["id"], 5);
    assert_eq!(frames[4]["error"]["code"], -32602);
    assert_eq!(frames[7]["id"], 8);
    assert_eq!(frames[7]["error"]["code"], -32602);

    assert_eq!(frames[5]["id"], 6);
    assert_eq!(frames[5]["result"]["isError"], false);
    assert_eq!(
        frames[5]["result"]["content"][0]["text"].as_str().unwrap(),
        expected_version
    );

    assert_eq!(frames[6]["id"], 7);
    assert_eq!(frames[6]["result"]["isError"], false);
    assert_eq!(
        frames[6]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .trim_end(),
        wefton_cli::help_detail::leader_guide_text().trim_end()
    );
}

#[test]
fn mcp_tool_list_is_derived_from_the_registered_commands() {
    use wefton_cli::command_registry::{command_registry, register_output_group};
    use wefton_feature_ports::commands::{CommandSpec, GlobalContext};
    let context = GlobalContext {
        data_dir: std::path::PathBuf::new(),
        data_source: "none".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let registry = command_registry(
        context.clone(),
        std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    register_output_group(
        &registry,
        CommandSpec {
            group: "probe-derived".into(),
            subcommands: Vec::new(),
            usage: vec!["probe-derived [options]".into()],
        },
        |_, _, _| Ok(wefton_cli::cli_output::ExitCode::Success),
    )
    .unwrap();
    let line = "{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"tools/list\"}\n";
    let mut output = Vec::new();
    let mut reader = std::io::BufReader::new(line.as_bytes());
    wefton_cli::mcp_stdio::run_loop(
        &mut reader,
        &mut output,
        &registry,
        &|_| Ok(context.clone()),
        &wefton_cli::mcp_stdio::McpSessionConfig::legacy(),
    )
    .unwrap();
    let frame: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let tools = frame["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "probe-derived");
    assert!(tools[0]["inputSchema"]["properties"]["args"]["type"] == "array");
}

#[cfg(target_os = "linux")]
mod dispatch {
    use super::*;
    use serde_json::{Value, json};
    use std::path::Path;

    fn mcp(root: &Path, data: &Path, args: &[&str]) -> Value {
        let mut child = isolated_command(root, data)
            .args(["mcp", "--mcp-surface", "legacy"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let query = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"dispatch","arguments":{"args":args}}});
        writeln!(child.stdin.take().unwrap(), "{query}").unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()["result"].clone()
    }

    fn record<'a>(project: &'a str, verdict: &'a str) -> Vec<&'a str> {
        vec![
            "dispatch",
            "record",
            "--project",
            project,
            "--goal-id",
            "g",
            "--task-id",
            "same",
            "--attempt-id",
            project,
            "--kind",
            "review",
            "--runtime",
            "rt",
            "--model",
            "model",
            "--tier",
            "T1",
            "--wall-seconds",
            "1",
            "--cost-usd",
            "1.25",
            "--verdict",
            verdict,
            "--json",
        ]
    }

    #[test]
    fn pmg38_missing_root() {
        let dir = data_root("missing");
        let root = dir.path();
        let missing = root.join("missing");
        let args = record("sentinel", "PASS");
        let result = isolated_command(root, &missing)
            .args(&args)
            .output()
            .unwrap();
        assert!(!result.status.success(), "{result:?}");
        assert!(!root.join("dispatcher").exists());
        assert_eq!(mcp(root, &missing, &args[1..])["isError"], true);
        assert!(!root.join("dispatcher").exists());
        installed_stdout(&args, root, root);
        let result = isolated_command(root, &missing)
            .args(["dispatch", "telemetry", "--json"])
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&result.stdout).contains("sentinel"));
        let result = mcp(root, &missing, &["telemetry", "--json"]);
        assert!(!result.to_string().contains("sentinel"));
    }

    #[test]
    fn pmg38_refresh_error_missing_task() {
        let dir = data_root("refresh");
        let root = dir.path();
        let plan = json!({
            "plan_id":"review", "project_id":"project_0123456789abcdef0123456789abcdef",
            "status":"reviewing", "reviewer_agent_id":"reviewer", "task_id":"missing"
        });
        std::fs::create_dir(root.join("dispatcher")).unwrap();
        let path = root.join("dispatcher/plans.jsonl");
        std::fs::write(&path, plan.to_string()).unwrap();
        let args = ["dispatch", "show", "--plan", "review", "--json"];
        let result = isolated_command(root, root).args(args).output().unwrap();
        assert!(!result.status.success(), "{result:?}");
        let response = mcp(root, root, &args[1..]);
        assert_eq!(response["isError"], true, "{response}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), plan.to_string());
    }

    #[test]
    fn pmg38_project_telemetry() {
        let dir = data_root("scoped");
        let root = dir.path();
        for (id, v) in [("A", "PASS"), ("B", "FAIL")] {
            installed_stdout(&record(id, v), root, root);
        }
        let mut journal = std::fs::OpenOptions::new()
            .append(true)
            .open(root.join("dispatcher/telemetry.jsonl"))
            .unwrap();
        let legacy = json!({"attempt_id":"old","task_id":"same","goal_id":"g",
            "runtime":"rt","model":"model","tier":"T1","wall_seconds":1,"verdict":"PASS"});
        writeln!(journal, "{legacy}").unwrap();
        drop(journal);
        for (id, pct) in [("A", 100.), ("B", 0.)] {
            let args = ["dispatch", "telemetry", "--project", id, "--json"];
            let cli: Value = serde_json::from_str(&installed_stdout(&args, root, root)).unwrap();
            assert_eq!(cli["first_pass"]["rate_percent"], pct);
            assert_eq!(cli["attempts"].as_array().unwrap().len(), 1);
            assert_eq!(cli["attempts"][0]["attempt_id"], id);
            assert_eq!(cli["optimiser_table"][0]["total_cost_usd"], 1.25);
            let response = mcp(root, root, &args[1..]);
            assert_eq!(response["isError"], false, "{response}");
            let body: Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(body, cli);
        }
        let all: Value = serde_json::from_str(&installed_stdout(
            &["dispatch", "telemetry", "--json"],
            root,
            root,
        ))
        .unwrap();
        assert_eq!(all["first_pass"]["rate_percent"], 50.0);
        assert_eq!(all["attempts"].as_array().unwrap().len(), 3);
        assert_eq!(all["attempts"][2]["kind"], "worker");
        assert_eq!(all["first_pass"]["tasks"], 2);
    }
}

#[cfg(target_os = "linux")]
pub(super) fn check_setup_mcp(args: &[&str]) {
    use crate::harness::ext::{command_output, wait_for_command};
    use serde_json::Value;
    use std::io::Seek;
    let temp = data_root("mcp-default");
    let root = temp.path();
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    let run = || {
        let mut input = tempfile::tempfile_in(root).unwrap();
        input.write_all(br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task","arguments":{"args":["create","--example"]}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"wefton_search","arguments":{"query":"private-query","byte_budget":1}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"version","arguments":{"args":["--actor","human:forged"]}}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"wefton_status","arguments":{}}}
{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"unknown"}}
"#).unwrap();
        input.rewind().unwrap();
        let output = tempfile::tempfile_in(root).unwrap();
        let child = isolated_command(root, &data)
            .args(args)
            .env("WEFTON_PRINCIPAL", "agent:bound")
            .stdin(input)
            .stdout(output.try_clone().unwrap())
            .spawn()
            .unwrap();
        let (status, timeout) = wait_for_command(child, std::time::Duration::from_secs(60));
        assert!(!timeout && status.success());
        let bytes = command_output(output, 1024 * 1024);
        let frames: Vec<Value> = std::str::from_utf8(&bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(frames.len(), 6);
        frames
    };
    let frames = run();
    let tools = frames[0]["result"]["tools"].as_array().unwrap();
    let leader = wefton_cli::agent_tools::AgentProfile::Leader;
    assert_eq!(tools.len(), 13);
    for name in leader
        .typed_tools()
        .iter()
        .chain(leader.orchestration_groups())
    {
        assert!(tools.iter().any(|tool| tool["name"] == *name), "{name}");
    }
    assert_eq!(frames[1]["result"]["isError"], false, "{}", frames[1]);
    assert_eq!(frames[2]["result"]["isError"], true);
    assert_eq!(frames[3]["result"]["isError"], true);
    assert_eq!(frames[4]["result"]["isError"], false);
    assert!(frames[4]["result"]["structuredContent"]["index"].is_object());
    assert_eq!(frames[5]["error"]["code"], -32602);
    let path = data.join(wefton_cli::mcp_stdio::MCP_AUDIT_FILE);
    let audit =
        String::from_utf8(command_output(std::fs::File::open(&path).unwrap(), 16384)).unwrap();
    for hidden in ["private-query", "human:forged", "--example"] {
        assert!(!audit.contains(hidden));
    }
    let rows: Vec<Value> = audit
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 5);
    for row in &rows {
        assert_eq!(row["caller"], "agent:bound");
        assert!(row["started_unix_ms"].as_u64().unwrap() > 0);
        assert!(row["duration_ms"].is_u64());
    }
    assert_eq!(rows[0]["outcome"], "success");
    assert_eq!(rows[1]["tool"], "wefton_search");
    assert_eq!(rows[1]["arguments"]["query"], 13);
    assert_eq!(rows[2]["reason"], "forbidden");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(path).unwrap();
    let warned = run();
    for i in 1..5 {
        assert_eq!(
            warned[i]["result"]["content"][0],
            frames[i]["result"]["content"][0]
        );
        assert_eq!(
            warned[i]["result"]["isError"],
            frames[i]["result"]["isError"]
        );
        assert!(
            warned[i]["result"]["content"][1]["text"]
                .as_str()
                .unwrap()
                .contains(wefton_cli::mcp_stdio::AUDIT_WRITE_REASON)
        );
    }
    assert_eq!(
        warned[4]["result"]["structuredContent"],
        frames[4]["result"]["structuredContent"]
    );
    assert_eq!(warned[5]["error"]["code"], -32602);
    assert_eq!(
        warned[5]["error"]["data"]["code"],
        wefton_cli::mcp_stdio::AUDIT_WRITE_REASON
    );
}

#[cfg(target_os = "linux")]
#[test]
fn setup_mcp_default_serves_leader_and_preserves_audited_results() {
    check_setup_mcp(&["mcp"]);
}
