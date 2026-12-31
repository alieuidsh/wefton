//! ACCEPTANCE: migrated to the typed 3+1 surface.
#![cfg(target_os = "linux")]
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

fn isolated(root: &Path, data: &Path) -> Command {
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("HOME", root.join("home"))
        .env("USERPROFILE", root.join("home"))
        .env("WEFTON_DATA_DIR", data)
        .env("TZ", "UTC")
        .env("LANG", "C")
        .current_dir(root);
    cmd
}

#[test]
fn udb6_mcp_ping_structured_library_args_and_error_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    std::fs::create_dir(root.join("home")).unwrap();
    let docs = root.join("corpus");
    std::fs::create_dir(&docs).unwrap();
    std::fs::write(
        docs.join("guide.md"),
        "# Guide\nHybrid retrieval with cobalt beacon phrase.\n",
    )
    .unwrap();

    assert!(
        isolated(&root, &data)
            .args([
                "library",
                "add",
                "--root",
                docs.to_str().unwrap(),
                "--id",
                "docs",
            ])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        isolated(&root, &data)
            .args(["library", "index", "docs", "--no-embed"])
            .status()
            .unwrap()
            .success()
    );

    let mut child = isolated(&root, &data)
        .args([
            "mcp",
            "--profile",
            "researcher",
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wefton mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    fn send_and_read(
        stdin: &mut std::process::ChildStdin,
        stdout: &mut BufReader<std::process::ChildStdout>,
        raw: &str,
    ) -> serde_json::Value {
        stdin.write_all(raw.as_bytes()).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        assert!(stdout.read_line(&mut line).unwrap() > 0, "eof from mcp");
        serde_json::from_str(line.trim()).unwrap()
    }

    let init = send_and_read(
        &mut stdin,
        &mut stdout,
        "\u{feff}{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\r\n",
    );
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "wefton");

    let ping = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
    );
    assert_eq!(ping["id"], 2);
    assert_eq!(ping["result"], serde_json::json!({}));

    let bad_json = send_and_read(&mut stdin, &mut stdout, "{\n");
    assert_eq!(bad_json["error"]["code"], -32700);

    let unknown_method = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"unknown/method\"}\n",
    );
    assert_eq!(unknown_method["error"]["code"], -32601);

    let unknown_tool = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"no_such_tool\",\"arguments\":{}}}\n",
    );
    assert_eq!(unknown_tool["error"]["code"], -32602);

    stdin
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .unwrap();
    stdin.flush().unwrap();

    let find = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"wefton_search\",\"arguments\":{\"query\":\"cobalt beacon\",\"source\":\"docs\",\"docs_mode\":\"keyword\",\"libraries\":[\"docs\"],\"byte_budget\":4000}}}\n",
    );
    assert_eq!(find["id"], 5);
    assert_eq!(find["result"]["isError"], false, "{find}");
    let find_body = &find["result"]["structuredContent"];
    assert_eq!(find_body["ok"], true, "{find_body}");
    assert_eq!(find_body["docs"]["hits"][0]["path"], "guide.md");
    assert_eq!(find_body["docs"]["hits"][0]["library"], "docs");
    assert!(!find_body["docs"]["hits"].as_array().unwrap().is_empty());

    // A structured-object call with only `query` still gets the structured
    // shape (mode/libraries/hits), not the legacy `{query, results}` body.
    let find_q = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":55,\"method\":\"tools/call\",\"params\":{\"name\":\"wefton_search\",\"arguments\":{\"query\":\"cobalt beacon\",\"source\":\"docs\"}}}\n",
    );
    assert_eq!(find_q["result"]["isError"], false, "{find_q}");
    let find_q_body = &find_q["result"]["structuredContent"];
    assert_eq!(find_q_body["ok"], true, "{find_q_body}");
    assert!(find_q_body["docs"]["libraries"].is_array(), "{find_q_body}");
    assert!(find_q_body["docs"]["hits"].is_array(), "{find_q_body}");

    let status_frame = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"wefton_status\",\"arguments\":{}}}\n",
    );
    assert_eq!(status_frame["result"]["isError"], false, "{status_frame}");
    let status_body = &status_frame["result"]["structuredContent"];
    assert_eq!(status_body["libraries"]["libraries"][0]["documents"], 1);
    assert_eq!(status_body["libraries"]["libraries"][0]["chunks"], 1);
    assert_eq!(status_body["libraries"]["libraries"][0]["vectors"], 0);

    let missing = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"wefton_search\",\"arguments\":{\"query\":\"cobalt\",\"source\":\"docs\",\"libraries\":[\"does-not-exist\"]}}}\n",
    );
    assert_eq!(missing["result"]["isError"], true, "{missing}");

    let ping_after = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"ping\"}\n",
    );
    assert_eq!(ping_after["result"], serde_json::json!({}));

    // `tools/list` must advertise the structured object form so
    // schema-validating clients can discover and legally send it.
    let list = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/list\",\"params\":{}}\n",
    );
    assert_eq!(list["id"], 9);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(
        !tools
            .iter()
            .any(|t| t["name"] == "wefton_find" || t["name"] == "wefton_library_status"),
        "old overlapping search names must not be offered: {tools:?}"
    );
    let find_tool = tools
        .iter()
        .find(|t| t["name"] == "wefton_search")
        .expect("wefton_search advertised");
    assert_eq!(
        find_tool["inputSchema"]["additionalProperties"],
        serde_json::json!(false)
    );
    let find_props = find_tool["inputSchema"]["properties"].as_object().unwrap();
    for key in [
        "query",
        "source",
        "code_kind",
        "docs_mode",
        "libraries",
        "byte_budget",
    ] {
        assert!(
            find_props.contains_key(key),
            "wefton_search schema must advertise {key}: {find_tool}"
        );
    }
    let status_tool = tools
        .iter()
        .find(|t| t["name"] == "wefton_status")
        .expect("wefton_status advertised");
    assert_eq!(
        status_tool["inputSchema"]["additionalProperties"],
        serde_json::json!(false)
    );
    assert_eq!(status_tool["annotations"]["readOnlyHint"], true);

    // An out-of-range byte budget is refused with an actionable error.
    let k_zero = send_and_read(
        &mut stdin,
        &mut stdout,
        "{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{\"name\":\"wefton_search\",\"arguments\":{\"query\":\"cobalt\",\"byte_budget\":100}}}\n",
    );
    assert_eq!(k_zero["id"], 10);
    assert_eq!(k_zero["result"]["isError"], true, "{k_zero}");

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "mcp exit 0 on EOF: {status:?}");
}
