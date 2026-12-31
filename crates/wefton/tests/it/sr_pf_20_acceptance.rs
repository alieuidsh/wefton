//! ACCEPTANCE:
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

fn run(root: &Path, data: &Path, args: &[&str]) -> (bool, serde_json::Value) {
    let output = isolated(root, data).args(args).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let value: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or_else(|_| {
        panic!(
            "stdout {text:?} stderr {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.success(), value)
}

#[test]
fn find_and_status_over_mcp_and_cli_with_scope_refusal() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let temp = tempfile::tempdir().unwrap();
    let root_dir = temp.path().canonicalize().unwrap();
    let data = root_dir.join("data");
    let home = root_dir.join("home");
    std::fs::create_dir(&home).unwrap();
    let corpus = root_dir.join("leader-memory");
    std::fs::create_dir(&corpus).unwrap();
    std::fs::write(
        corpus.join("ruling.md"),
        "# Retrieval ruling\nThe lantern needle phrase marks the passage.\nSecond line here.\n",
    )
    .unwrap();

    // Register, index the temp folder as the (global) leader-memory library.
    let (ok, added) = run(
        &root_dir,
        &data,
        &[
            "library",
            "add",
            "--root",
            corpus.to_str().unwrap(),
            "--id",
            "leader-memory",
        ],
    );
    assert!(ok, "{added}");
    let (ok, indexed) = run(&root_dir, &data, &["library", "index", "leader-memory"]);
    assert!(ok, "{indexed}");
    assert_eq!(indexed["files_changed"], 1);

    // CLI find (acceptance 3 baseline).
    let (ok, cli_find) = run(
        &root_dir,
        &data,
        &[
            "library",
            "find",
            "--query",
            "lantern needle",
            "--library",
            "leader-memory",
        ],
    );
    assert!(ok, "{cli_find}");
    let results = cli_find["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{cli_find}");
    assert_eq!(results[0]["library"], "leader-memory");
    assert_eq!(results[0]["path"], "ruling.md");
    assert_eq!(results[0]["line_start"], 1);
    assert!(results[0]["line_end"].as_i64().unwrap() >= 2);
    assert!(
        results[0]["snippet"]
            .as_str()
            .unwrap()
            .contains("lantern needle")
    );

    // CLI status (acceptance 2 baseline).
    let (ok, cli_status) = run(
        &root_dir,
        &data,
        &["library", "status", "--library", "leader-memory"],
    );
    assert!(ok, "{cli_status}");
    assert_eq!(cli_status["libraries"][0]["root"], corpus.to_str().unwrap());
    assert_eq!(cli_status["libraries"][0]["documents"], 1);
    assert!(cli_status["libraries"][0]["last_indexed_at"].is_string());
    assert_eq!(cli_status["libraries"][0]["freshness"]["state"], "indexed");

    // MCP stdio: tools/list generation, wefton_search, wefton_status (typed surface).
    let mut child = isolated(&root_dir, &data)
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
    fn call(
        stdin: &mut std::process::ChildStdin,
        stdout: &mut impl BufRead,
        id: u32,
        name: &str,
        args_json: &str,
    ) -> serde_json::Value {
        writeln!(
            stdin,
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{args_json}}}}}"
        )
        .unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        assert!(
            stdout.read_line(&mut line).unwrap() > 0,
            "mcp closed stdout"
        );
        serde_json::from_str(line.trim()).unwrap()
    }
    writeln!(
        stdin,
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{{}}}}"
    )
    .unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    assert!(stdout.read_line(&mut line).unwrap() > 0);
    let list: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"wefton_search"), "{names:?}");
    assert!(names.contains(&"wefton_status"), "{names:?}");
    assert!(!names.contains(&"wefton_find"), "{names:?}");
    assert!(!names.contains(&"wefton_library_status"), "{names:?}");

    let frame = call(
        &mut stdin,
        &mut stdout,
        2,
        "wefton_search",
        "{\"query\":\"lantern needle\",\"source\":\"docs\",\"libraries\":[\"leader-memory\"]}",
    );
    assert_eq!(frame["result"]["isError"], false, "{frame}");
    // Same hits as the CLI baseline, through the fused surface.
    let mcp_hits = frame["result"]["structuredContent"]["docs"]["hits"]
        .as_array()
        .unwrap();
    let cli_hits = cli_find["results"].as_array().unwrap();
    assert_eq!(mcp_hits.len(), cli_hits.len(), "{frame}");
    assert_eq!(mcp_hits[0]["path"], cli_hits[0]["path"]);
    assert_eq!(mcp_hits[0]["library"], cli_hits[0]["library"]);

    let frame = call(&mut stdin, &mut stdout, 3, "wefton_status", "{}");
    assert_eq!(frame["result"]["isError"], false, "{frame}");
    // The library half of the merged status equals the CLI baseline.
    assert_eq!(
        frame["result"]["structuredContent"]["libraries"], cli_status,
        "{frame}"
    );
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "mcp exits 0 at EOF: {status:?}");

    // Project-scoped library: refused for another project (acceptance 4).
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "project1".into(),
                fields: [(
                    "repo".into(),
                    JsonValue::String(root_dir.join("elsewhere").to_string_lossy().into_owned()),
                )]
                .into(),
            },
        )
        .unwrap();
    let secret = root_dir.join("secret-corpus");
    std::fs::create_dir(&secret).unwrap();
    std::fs::write(secret.join("s.md"), "# Secret\nlantern needle classified\n").unwrap();
    let (ok, v) = run(
        &root_dir,
        &data,
        &[
            "library",
            "add",
            "--root",
            secret.to_str().unwrap(),
            "--id",
            "secret-lib",
            "--scope",
            "project:project1",
        ],
    );
    assert!(ok, "{v}");
    let (ok, v) = run(&root_dir, &data, &["library", "index", "secret-lib"]);
    assert!(ok, "{v}");

    // Allowed when the caller scope is that project.
    let (ok, v) = run(
        &root_dir,
        &data,
        &[
            "library",
            "find",
            "--query",
            "lantern needle",
            "--library",
            "secret-lib",
            "--project",
            "project1",
        ],
    );
    assert!(ok, "{v}");
    assert_eq!(v["results"][0]["path"], "s.md");

    // Refused for another project, bilingual message + stable reason code.
    let (ok, refused) = run(
        &root_dir,
        &data,
        &[
            "library",
            "find",
            "--query",
            "lantern needle",
            "--library",
            "secret-lib",
            "--project",
            "other-project",
        ],
    );
    assert!(!ok, "{refused}");
    assert_eq!(refused["error"]["code"], "Forbidden");
    assert_eq!(refused["error"]["reason"], "library_scope_forbidden");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("not readable"), "{message}");
    assert!(message.contains("無法讀取"), "{message}");

    // Same refusal through MCP wefton_search (named library outside scope).
    let mut child = isolated(&root_dir, &data)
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
    writeln!(
        stdin,
        "{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{{\"name\":\"wefton_search\",\"arguments\":{{\"query\":\"lantern needle\",\"source\":\"docs\",\"libraries\":[\"secret-lib\"]}}}}}}"
    )
    .unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    assert!(stdout.read_line(&mut line).unwrap() > 0);
    let frame: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(frame["result"]["isError"], true, "{frame}");
    let text = frame["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("library_scope_forbidden"), "{text}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
}
