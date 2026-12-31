//! ACCEPTANCE:
#![cfg(target_os = "linux")]
use crate::harness::mcp_cmd::*;
use std::io::{BufReader, Write};
use std::process::Stdio;

fn data_root(label: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(label)
        .tempdir()
        .expect("acceptance temp dir")
}

#[test]
fn slim_server_mcp_stdio_serves_cli_tools_from_the_installed_binary() {
    let temp = data_root("wefton slim_server_mcp ");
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
        "{\"name\": \"no-such-tool\", \"arguments\": {}}",
    );
    let frames = reply_lines(&mut stdout, 4);
    drop(stdin);
    let status = child.wait().expect("wait for wefton mcp");
    assert!(status.success(), "mcp server exits 0 at EOF: {status:?}");
    assert_eq!(frames[0]["id"], 1);
    assert_eq!(frames[0]["result"]["protocolVersion"], "2024-11-05");
    let names: Vec<&str> = frames[1]["result"]["tools"]
        .as_array()
        .expect("tools/list yields a tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool has a name"))
        .collect();
    assert!(
        names.contains(&"version") && names.contains(&"task"),
        "tools/list covers the CLI table: {names:?}"
    );
    assert_eq!(frames[2]["id"], 3);
    assert_eq!(frames[2]["result"]["isError"], false);
    assert_eq!(
        frames[2]["result"]["content"][0]["text"].as_str().unwrap(),
        expected_version
    );
    assert_eq!(frames[3]["id"], 4);
    assert_eq!(frames[3]["error"]["code"], -32602);
}
