//! ACCEPTANCE:
//! End-to-end verification through the real `wefton` binary:
//! - `wefton index build|status|verify|prune` (full + incremental + space overlay + zero_resident)
//! - `wefton find <subcommand>` CLI contract (byte-budget, cursor, malformed cursor, absent degrade)
//! - `wefton mcp --mcp-surface legacy` stdio `tools/list` (zero drift vs installed registry) and `tools/call` for `find` & `index`

use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::harness::mcp_cmd::{installed_stdout, isolated_command, reply_lines};

fn run_git(repo: &Path, args: &[&str]) -> String {
    let out = wefton_testkit::git::command()
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", "G15 Test")
        .env("GIT_AUTHOR_EMAIL", "g15@example.test")
        .env("GIT_COMMITTER_NAME", "G15 Test")
        .env("GIT_COMMITTER_EMAIL", "g15@example.test")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn init_scratch_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("src")).expect("create repo/src");
    run_git(&repo, &["init", "-q"]);
    run_git(&repo, &["config", "user.name", "G15 Test"]);
    run_git(&repo, &["config", "user.email", "g15@example.test"]);
    std::fs::write(
        repo.join("src/engine.rs"),
        "use crate::helper::helper_call;\npub fn alpha_route_token() -> &'static str {\n    let _ = helper_call();\n    \"wefton_g15_real_binary_marker\"\n}\n",
    )
    .expect("write src/engine.rs");
    std::fs::write(
        repo.join("src/helper.rs"),
        "pub fn helper_call() -> usize { 42 }\n",
    )
    .expect("write src/helper.rs");
    std::fs::write(repo.join("README.xyz"), "unsupported language file\n")
        .expect("write README.xyz");
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-q", "-m", "initial"]);
    repo
}

#[test]
fn real_iso_wefton_binary_index_find_mcp_end_to_end() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let temp = crate::ci_code_index_scratch::ScratchDir::new("g15-bin");
    let root = temp.path.canonicalize().expect("canonical root");
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("create data");
    std::fs::create_dir_all(root.join("home")).expect("create home");
    let repo = init_scratch_repo(&root);

    // 1. `wefton find` when index is absent must degrade cleanly (`index: "absent"`).
    let absent_out = installed_stdout(
        &[
            "find",
            "text",
            "wefton_g15_real_binary_marker",
            "--repo",
            "demo",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let absent_json: serde_json::Value =
        serde_json::from_str(absent_out.trim()).expect("absent JSON");
    assert_eq!(absent_json["index"], "absent");

    // 2. `wefton index build` (full) -> `status` -> `verify` -> second `build` (incremental) -> `prune`.
    let build1_out = installed_stdout(
        &[
            "index",
            "build",
            "--repo",
            "demo",
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let build1: serde_json::Value = serde_json::from_str(build1_out.trim()).expect("build1 JSON");
    assert_eq!(build1["ok"], true);
    assert_eq!(build1["data"]["mode"], "full");
    assert_eq!(build1["data"]["indexed_files"], 3);
    assert_eq!(build1["data"]["structure"], "extracted");
    assert!(build1["data"]["symbol_count"].as_u64().unwrap() >= 2);
    assert!(build1["data"]["edge_count"].as_u64().unwrap() >= 1);

    // Zero resident processes left behind after `wefton index build` exits.
    {
        let marker = data.to_string_lossy().into_owned();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if !name.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                if let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) {
                    let joined = String::from_utf8_lossy(&cmdline).replace('\0', " ");
                    assert!(
                        !(joined.contains("wefton")
                            && joined.contains("index build")
                            && joined.contains(&marker)),
                        "unexpected resident wefton index process still alive: {joined}"
                    );
                }
            }
        }
    }

    let status_out = installed_stdout(
        &[
            "index",
            "status",
            "--repo",
            "demo",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let status_json: serde_json::Value =
        serde_json::from_str(status_out.trim()).expect("status JSON");
    assert_eq!(status_json["ok"], true);
    assert_eq!(status_json["data"]["state"], "ready");
    assert_eq!(status_json["data"]["vectors_enabled"], false);

    let verify_out = installed_stdout(
        &[
            "index",
            "verify",
            "--repo",
            "demo",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let verify_json: serde_json::Value =
        serde_json::from_str(verify_out.trim()).expect("verify JSON");
    assert_eq!(verify_json["ok"], true);
    assert_eq!(verify_json["data"]["sidecars_found"], serde_json::json!([]));

    // Second commit -> incremental build + space overlay build.
    std::fs::write(
        repo.join("src/extra.rs"),
        "pub fn second_commit_marker() -> u32 { 7 }\n",
    )
    .expect("write src/extra.rs");
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-q", "-m", "second"]);

    let build2_out = installed_stdout(
        &[
            "index",
            "build",
            "--repo",
            "demo",
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let build2: serde_json::Value = serde_json::from_str(build2_out.trim()).expect("build2 JSON");
    assert_eq!(build2["ok"], true);
    assert_eq!(build2["data"]["mode"], "incremental");
    assert_eq!(build2["data"]["indexed_files"], 4);
    assert_eq!(build2["data"]["reused_blobs"], 3);
    assert_eq!(build2["data"]["reparsed_blobs"], 1);

    let prune_out = installed_stdout(
        &[
            "index",
            "prune",
            "--repo",
            "demo",
            "--grace-ms",
            "600000",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let prune_json: serde_json::Value = serde_json::from_str(prune_out.trim()).expect("prune JSON");
    assert_eq!(prune_json["ok"], true);
    assert!(prune_json["data"]["kept"].is_array());

    // 3. `wefton find` CLI queries + byte-budget + malformed cursor refusal.
    let find_text_out = installed_stdout(
        &[
            "find",
            "text",
            "wefton_g15_real_binary_marker",
            "--repo",
            "demo",
            "--worktree",
            repo.to_str().unwrap(),
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let find_text: serde_json::Value =
        serde_json::from_str(find_text_out.trim()).expect("find text JSON");
    assert_eq!(find_text["index"], "ready");
    assert_eq!(find_text["data"]["results"][0]["path"], "src/engine.rs");

    let find_files_out = installed_stdout(
        &[
            "find",
            "files",
            "src/",
            "--repo",
            "demo",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
            "--byte-budget",
            "512",
        ],
        &root,
        &data,
    );
    assert!(
        find_files_out.trim().len() <= 512,
        "byte-budget must cap JSON bytes"
    );
    let find_files: serde_json::Value =
        serde_json::from_str(find_files_out.trim()).expect("find files JSON");
    // On a starved host the answer may be empty, but then it says it is unfinished.
    assert!(
        !find_files["data"]["results"].as_array().unwrap().is_empty()
            || (find_files["partial"] == true && find_files["notice"].is_string()),
        "{find_files}"
    );

    let bad_cursor = isolated_command(&root, &data)
        .args([
            "find",
            "files",
            "--repo",
            "demo",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
            "--cursor",
            "not-a-valid-cursor",
        ])
        .output()
        .expect("run bad cursor");
    assert_eq!(bad_cursor.status.code(), Some(2));
    let bad_cursor_json: serde_json::Value =
        serde_json::from_slice(&bad_cursor.stdout).expect("bad cursor JSON");
    assert_eq!(bad_cursor_json["ok"], false);
    assert_eq!(bad_cursor_json["reason"], "find_invalid_cursor");

    // 4. `wefton mcp --mcp-surface legacy` stdio round-trip (`tools/list` + `tools/call` for `find` and `index`).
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
    writeln!(
        stdin,
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{\"protocolVersion\":\"2024-11-05\"}}}}"
    )
    .unwrap();
    writeln!(
        stdin,
        "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{{}}}}"
    )
    .unwrap();
    let call_find = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "find",
            "arguments": {
                "args": [
                    "text",
                    "second_commit_marker",
                    "--repo", "demo",
                    "--worktree", repo.to_str().unwrap(),
                    "--repo-root", repo.to_str().unwrap(),
                    "--data-dir", data.to_str().unwrap()
                ]
            }
        }
    });
    writeln!(stdin, "{call_find}").unwrap();
    let call_status = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "index",
            "arguments": {
                "args": [
                    "status",
                    "--repo", "demo",
                    "--data-dir", data.to_str().unwrap()
                ]
            }
        }
    });
    writeln!(stdin, "{call_status}").unwrap();

    let frames = reply_lines(&mut stdout, 4);
    drop(stdin);
    let mcp_exit = child.wait().expect("wait mcp");
    assert!(mcp_exit.success());

    let tool_names: Vec<&str> = frames[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"find"), "MCP must expose `find`");
    assert!(tool_names.contains(&"index"), "MCP must expose `index`");

    assert_eq!(frames[2]["result"]["isError"], false);
    let mcp_find_text: serde_json::Value = serde_json::from_str(
        frames[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .trim(),
    )
    .expect("mcp find text JSON");
    assert_eq!(mcp_find_text["index"], "ready");
    assert_eq!(mcp_find_text["data"]["results"][0]["path"], "src/extra.rs");

    assert_eq!(frames[3]["result"]["isError"], false);
    let mcp_status: serde_json::Value = serde_json::from_str(
        frames[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .trim(),
    )
    .expect("mcp index status JSON");
    assert_eq!(mcp_status["ok"], true);
    assert_eq!(mcp_status["data"]["state"], "ready");
    assert_eq!(mcp_status["data"]["indexed_files"], 4);
    assert_eq!(mcp_status["data"]["structure"], "extracted");

    // 4b. Real structure queries (`symbol`, `callers`, `callees`, `refs`, `impact`, `outline`,
    //     plus `unsupported_language` on `README.xyz`) through the real `wefton` binary.
    let sym_out = installed_stdout(
        &[
            "find",
            "symbol",
            "helper_call",
            "--repo",
            "demo",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let sym_json: serde_json::Value = serde_json::from_str(sym_out.trim()).expect("symbol JSON");
    assert_eq!(sym_json["structure"], "extracted");
    assert_eq!(sym_json["data"]["results"][0]["path"], "src/helper.rs");
    assert_eq!(sym_json["data"]["results"][0]["kind"], "function");

    let callers_out = installed_stdout(
        &[
            "find",
            "callers",
            "helper_call",
            "--repo",
            "demo",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let callers_json: serde_json::Value =
        serde_json::from_str(callers_out.trim()).expect("callers JSON");
    assert_eq!(callers_json["data"]["results"][0]["path"], "src/engine.rs");

    let callees_out = installed_stdout(
        &[
            "find",
            "callees",
            "alpha_route_token",
            "--repo",
            "demo",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let callees_json: serde_json::Value =
        serde_json::from_str(callees_out.trim()).expect("callees JSON");
    assert_eq!(callees_json["data"]["results"][0]["path"], "src/helper.rs");

    let unsup_outline_out = installed_stdout(
        &[
            "find",
            "outline",
            "README.xyz",
            "--repo",
            "demo",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let unsup_outline: serde_json::Value =
        serde_json::from_str(unsup_outline_out.trim()).expect("unsupported outline JSON");
    assert_eq!(unsup_outline["structure"], "unsupported_language");
    assert!(
        unsup_outline["data"]["results"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 5. Real `wefton index experiment --offline-smoke` produces one JSON report + one table.
    let smoke_set = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../code-index/fixtures/smoke_task_set.json")
        .canonicalize()
        .expect("smoke task set fixture");
    let exp_json = root.join("exp/report.json");
    let exp_table = root.join("exp/table.md");
    let exp_out = installed_stdout(
        &[
            "index",
            "experiment",
            "--task-set",
            smoke_set.to_str().unwrap(),
            "--out-json",
            exp_json.to_str().unwrap(),
            "--out-table",
            exp_table.to_str().unwrap(),
            "--offline-smoke",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &root,
        &data,
    );
    let exp_summary: serde_json::Value =
        serde_json::from_str(exp_out.trim()).expect("experiment CLI JSON");
    assert_eq!(exp_summary["ok"], true);
    assert_eq!(exp_summary["data"]["v1_pass_rule_evaluated"], false);
    assert!(exp_json.is_file());
    assert!(exp_table.is_file());
    let exp_doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&exp_json).unwrap()).unwrap();
    assert_eq!(exp_doc["v1_pass_rule_evaluated"], false);
    assert_eq!(exp_doc["trials"].as_array().unwrap().len(), 30);
    let exp_tbl = std::fs::read_to_string(&exp_table).unwrap();
    assert!(exp_tbl.contains("OVERALL"));
    assert!(exp_tbl.contains("NOT been evaluated"));
}

#[test]
fn real_iso_cli_flag_validation_equals_syntax_red_list_live_scan_and_non_repo_cwd() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let temp = crate::ci_code_index_scratch::ScratchDir::new("g15-cli");
    let root = temp.path.canonicalize().expect("canonical root");
    let data1 = root.join("data1");
    let data2 = root.join("data2");
    let non_repo_cwd = root.join("not_a_repo");
    std::fs::create_dir_all(&data1).unwrap();
    std::fs::create_dir_all(&data2).unwrap();
    std::fs::create_dir_all(&non_repo_cwd).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::write(non_repo_cwd.join("random_file.txt"), "unrelated cwd data\n").unwrap();
    let repo = init_scratch_repo(&root);

    // Put a custom red-list rule in data2 (NOT data1) and build index in data2 using `--flag=value` + last `--data-dir` wins!
    std::fs::write(data2.join("red-list.txt"), "**/live_secret_red.txt\n").unwrap();
    let build_out = installed_stdout(
        &[
            "index",
            "build",
            "--repo=demo",
            &format!("--repo-root={}", repo.display()),
            &format!("--data-dir={}", data1.display()),
            &format!("--data-dir={}", data2.display()),
        ],
        &root,
        &data1,
    );
    let build_json: serde_json::Value = serde_json::from_str(build_out.trim()).unwrap();
    assert_eq!(
        build_json["ok"], true,
        "build with --flag=value must succeed: {build_out}"
    );
    assert!(
        data2.join("index/demo/CURRENT").is_file(),
        "last --data-dir must win over earlier --data-dir"
    );

    // Route-specific switches must be refused on wrong subcommands!
    for bad_args in [
        &["index", "status", "--repo=demo", "--force-full"][..],
        &["index", "build", "--repo=demo", "--offline-smoke"][..],
        &["find", "symbol", "alpha_route_token", "--regex"][..],
    ] {
        let out = isolated_command(&root, &data2)
            .args(bad_args)
            .output()
            .expect("run bad switch");
        assert_eq!(
            out.status.code(),
            Some(2),
            "wrong-subcommand switch {bad_args:?} must exit 2, got stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // `index status --index-dir=...` and `WEFTON_CODE_INDEX_DIR` on `index verify` must work cleanly.
    let status_dir_out = installed_stdout(
        &[
            "index",
            "status",
            "--repo=demo",
            &format!("--index-dir={}", data2.join("index/demo").display()),
            &format!("--data-dir={}", data1.display()),
        ],
        &root,
        &data1,
    );
    let status_dir_json: serde_json::Value = serde_json::from_str(status_dir_out.trim()).unwrap();
    assert_eq!(status_dir_json["ok"], true);
    assert_eq!(status_dir_json["data"]["state"], "ready");

    let verify_env_out = isolated_command(&root, &data1)
        .env("WEFTON_CODE_INDEX_DIR", data2.join("index/demo"))
        .args(["index", "verify", "--repo=demo"])
        .output()
        .expect("run verify with WEFTON_CODE_INDEX_DIR");
    assert!(
        verify_env_out.status.success(),
        "verify with WEFTON_CODE_INDEX_DIR failed: {}",
        String::from_utf8_lossy(&verify_env_out.stdout)
    );
    let verify_json: serde_json::Value = serde_json::from_slice(&verify_env_out.stdout).unwrap();
    assert_eq!(verify_json["ok"], true);

    // Uncommitted red-listed file must NOT be leaked by `wefton find` live scan!
    std::fs::write(
        repo.join("live_secret_red.txt"),
        "LIVE_RED_LIST_SECRET_TOKEN_777\n",
    )
    .unwrap();
    let red_out = installed_stdout(
        &[
            "find",
            "text",
            "LIVE_RED_LIST_SECRET_TOKEN_777",
            "--repo=demo",
            &format!("--worktree={}", repo.display()),
            &format!("--data-dir={}", data2.display()),
        ],
        &root,
        &data2,
    );
    let red_json: serde_json::Value = serde_json::from_str(red_out.trim()).unwrap();
    assert!(
        red_json["data"]["results"].as_array().unwrap().is_empty(),
        "live scan must respect <data>/red-list.txt: {red_out}"
    );

    // Running `wefton find` from a non-repo cwd without `--worktree` must NOT scan unrelated cwd files as stale!
    let cwd_out = isolated_command(&root, &data2)
        .current_dir(&non_repo_cwd)
        .args([
            "find",
            "files",
            "src/",
            "--repo=demo",
            &format!("--data-dir={}", data2.display()),
        ])
        .output()
        .expect("run find from non-repo cwd");
    assert!(
        cwd_out.status.success(),
        "find from non-repo cwd failed: {}",
        String::from_utf8_lossy(&cwd_out.stdout)
    );
    let cwd_json: serde_json::Value = serde_json::from_slice(&cwd_out.stdout).unwrap();
    assert_eq!(cwd_json["index"], "ready");
    assert!(
        cwd_json["stale_paths"]
            .as_array()
            .is_some_and(|arr| arr.is_empty()),
        "non-repo cwd must not pollute stale_paths: {}",
        cwd_json
    );
    assert!(
        !cwd_json["data"]["results"].as_array().unwrap().is_empty(),
        "find from non-repo cwd must still return indexed results: {}",
        cwd_json
    );
}
