use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};
use wefton_feature_ports::commands::{CommandRegistry, GlobalContext};

use crate::harness;

fn registered_paths() -> BTreeSet<Vec<String>> {
    let context = GlobalContext {
        data_dir: PathBuf::new(),
        data_source: "none".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let unused: wefton_cli::command_registry::OutputHandler =
        |_, _, _| unreachable!("only enumerate the registry here");
    let handlers = wefton::installed_command_handlers(unused, unused);
    let registry = wefton_cli::compose::installed_command_registry(context, unused, &handlers)
        .expect("build the installed registry");
    let mut paths = BTreeSet::new();
    for spec in registry.commands() {
        paths.insert(vec![spec.group.clone()]);
        for sub in spec.subcommands {
            let mut path = vec![spec.group.clone()];
            path.extend(sub.split_whitespace().map(str::to_owned));
            for &(route, _) in wefton_feature_ports::commands::flags::INSTALLED_ROUTES.iter() {
                let words = route
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                if words.starts_with(&path) {
                    paths.insert(words);
                }
            }
            paths.insert(path);
        }
    }
    assert!(!paths.is_empty());
    paths
}

fn golden_path(dir: &Path, route: &[String]) -> PathBuf {
    let mut path = dir.to_owned();
    for word in route {
        path.push(word);
    }
    path.with_extension("json")
}

fn isolated_command(program: &str, root: &Path, data: &Path) -> Command {
    let mut command = wefton_testkit::command_from(program);
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("WEFTON_DATA_DIR", data)
        .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1")
        .env("TZ", "UTC")
        .env("LANG", "C")
        .current_dir(root);
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    command
}

// Help is a single installed process. Capture both complete streams in
// anonymous files so hundreds of short calls need no pipe-reader threads.
fn help_output(command: &mut Command) -> Output {
    let limit = Duration::from_secs(35);
    #[cfg(target_os = "linux")]
    {
        use harness::ext::{command_output, wait_for_command};
        use std::process::Stdio;
        let stdout = tempfile::tempfile().unwrap();
        let stderr = tempfile::tempfile().unwrap();
        let child = command
            .stdin(Stdio::null())
            .stdout(stdout.try_clone().unwrap())
            .stderr(stderr.try_clone().unwrap())
            .spawn()
            .expect("run installed wefton help");
        let (status, timed_out) = wait_for_command(child, limit);
        assert!(!timed_out, "help timed out: {:?}", command.get_args());
        Output {
            status,
            stdout: command_output(stdout, 8 << 20),
            stderr: command_output(stderr, 8 << 20),
        }
    }
    #[cfg(not(target_os = "linux"))]
    harness::ext::run_command_timeout(command, limit).expect("run installed wefton help")
}

fn run(root: &Path, data: &Path, argv: &[String]) -> Output {
    let mut command = isolated_command(env!("CARGO_BIN_EXE_wefton"), root, data);
    if argv[0] == "uninstall" {
        command.env("PATH", root);
    }
    command.args(argv);
    let output = if argv.last().is_some_and(|arg| arg == "--help") {
        help_output(&mut command)
    } else {
        harness::ext::run_command_timeout(&mut command, Duration::from_secs(35))
            .unwrap_or_else(|error| panic!("execute wefton {argv:?}: {error}"))
    };
    assert!(
        matches!(output.status.code(), Some(0 | 1 | 2 | 3 | 6)),
        "wefton {argv:?} did not yield a CLI result: {} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    output
}

fn minimal_args(command: &str) -> &[&str] {
    match command {
        "version" => &["--json"],
        "status" => &["--json", "--data-dir", "<DATA>/missing"],
        "doctor" => &["--no-canary", "--data-dir", "<DATA>/missing"],
        // Keep discovery independent of the checkout and mount containing TMPDIR.
        "find files" | "find outline" => &["--worktree", "<DATA>/home"],
        "index build" => &["--repo-root", "<DATA>/missing"],
        "batch" => &["--file", "<DATA>/batch.json"],
        "backup create" => &["--output", "<DATA>/backup", "--key-file", "<DATA>/key"],
        "backup restore" => &[
            "<DATA>/backup",
            "--data-dir",
            "<DATA>/data",
            "--key-file",
            "<DATA>/key",
        ],
        "context set" => &["--actor", "human:golden"],
        "maintenance" => &[
            "--dry-run",
            "--only",
            "review-packets",
            "--actor",
            "human:golden",
        ],
        "setup" => &["--operation", "actions"],
        "agent ask" => &[
            "--project",
            "golden",
            "--actor",
            "human:golden",
            "--agent",
            "golden",
            "--task",
            "golden",
            "--task-text",
            "Golden test",
        ],
        "agent retire" => &["golden", "--actor", "human:golden"],
        "agent spawn" => &[
            "--project",
            "golden",
            "--actor",
            "human:golden",
            "--name",
            "golden",
            "--task-title",
            "Golden test",
        ],
        "project open" => &[
            "--actor",
            "human:golden",
            "--name",
            "golden",
            "--repo",
            "<DATA>/repo",
            "--worktree",
            "<DATA>/worktree",
            "--evidence-dir",
            "<DATA>/evidence",
            "--owner-agent",
            "golden",
        ],
        "project set-main-branch" => &["master", "--project", "golden", "--actor", "human:golden"],
        "project move" => &[
            "--project",
            "golden",
            "--repo",
            "<DATA>/repo",
            "--actor",
            "human:golden",
        ],
        "project limits show" => &["--project", "golden"],
        "project limits set" => &["--project", "golden", "--actor", "human:golden", "quota=1"],
        "project memory add" => &["--project", "golden", "--text", "golden note"],
        "project memory list" => &["--project", "golden"],
        "project memory remove" => &["golden-entry", "--project", "golden"],
        "review assign" => &["golden", "--project", "golden", "--actor", "human:golden"],
        "review record" => &[
            "golden",
            "--project",
            "golden",
            "--actor",
            "human:golden",
            "--reviewer",
            "golden",
            "--verdict",
            "PASS",
        ],
        "review ledger query" => &["--project", "golden"],
        "review ledger explain" => &["--project", "golden", "--task", "golden"],
        "review ledger export" => &[
            "--project",
            "golden",
            "--task",
            "golden",
            "--out",
            "<DATA>/bundle.json",
        ],
        "review ledger verify" => &["--bundle", "<DATA>/missing.json"],
        "runner start" | "runner stop" | "runner run" => &["--project", "golden"],
        "runner status" => &["--project", "golden", "--json"],
        "red-list add" => &["<DATA>/other-project", "--actor", "human:golden", "--json"],
        "red-list list" => &["--json"],
        "red-list remove" => &["<DATA>/other-project", "--actor", "human:golden", "--json"],
        "runtime-hold clear" => &["--pool", "golden", "--actor", "human:golden"],
        "session run" => &[
            "--project",
            "golden",
            "--actor",
            "human:golden",
            "--agent",
            "golden",
        ],
        "skill route" => &["--project", "golden", "--task", "Golden test"],
        "task close" => &["golden", "--actor", "human:golden"],
        "task precheck" => &["golden", "--actor", "agent:golden"],
        "task report" => &[
            "golden",
            "--actor",
            "human:golden",
            "--summary",
            "Golden test",
        ],
        "usage" | "usage status" | "usage report" | "usage alerts" => {
            &["--project", "golden", "--actor", "human:golden", "--json"]
        }
        "wait" => &[
            "--project",
            "golden",
            "--actor",
            "human:golden",
            "--timeout",
            "1",
            "--json",
        ],
        _ => &[],
    }
}

fn expand_args(root: &Path, args: &[&str]) -> Vec<String> {
    args.iter()
        .map(|arg| arg.replace("<DATA>", root.to_str().unwrap()))
        .collect()
}

fn prepare_backup(root: &Path) {
    fs::create_dir(root.join("backup")).unwrap();
    wefton_storage::st_backup::backup_keygen(&root.join("key")).unwrap();
}

fn prepare_project(root: &Path, data: &Path) {
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(root.join("evidence")).unwrap();
    let git = |args: &[&str]| {
        let output = isolated_command("/usr/bin/git", root, data)
            .args(wefton_testkit::git::OPT_OUT_ARGS)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=Golden",
                "-c",
                "user.email=golden@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    };
    git(&["init", "--quiet", "-b", "main"]);
    git(&["commit", "--quiet", "--allow-empty", "-m", "Golden fixture"]);
    let top = repo.to_str().unwrap();
    let common = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    let head = git(&["rev-parse", "HEAD"]);
    let identity = wefton_isolation::iso_init::git_identity(top, &common, &head, "main");
    let sandbox = data.join("sandbox");
    fs::create_dir_all(&sandbox).unwrap();
    let metadata = json!({
        "git": true, "head": head, "branch": "main", "toplevel": top,
        "common_dir": common, "identity_sha256": identity,
    });
    fs::write(sandbox.join("git-metadata.json"), metadata.to_string()).unwrap();
    let roots = json!({"write": [root]});
    fs::write(sandbox.join("approved-roots.json"), roots.to_string()).unwrap();
}

fn normalize(text: Vec<u8>, root: &Path) -> String {
    let text = String::from_utf8(text)
        .expect("installed CLI output is UTF-8")
        .replace(root.to_str().unwrap(), "<DATA>");
    scrub_wsl_volatile(&text)
}

/// Remove the parts of a JSON report that depend on the machine: the
/// packages this machine lacks for the desktop, the `wsl` status
/// object and any `wsl_*` fault or step. They legitimately differ between
/// plain Linux, WSL2 with systemd and WSL2 without, so goldens cannot pin
/// them; dedicated acceptance tests cover them instead. Anything else —
/// including output that is no JSON report — comes back byte-identical.
fn scrub_wsl_volatile(text: &str) -> String {
    if !text.contains("\"wsl\"") && !text.contains("wsl_") && !text.contains("\"missingPackages\"")
    {
        return text.to_owned();
    }
    let mut value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => return text.to_owned(),
    };
    let mut scrubbed = false;
    if let Some(object) = value.as_object_mut() {
        scrubbed |= object.remove("wsl").is_some();
        if let Some(desktop) = object.get_mut("desktop").and_then(Value::as_object_mut) {
            scrubbed |= desktop.remove("missingPackages").is_some();
        }
        for key in ["human_steps", "platform_faults"] {
            if let Some(items) = object.get_mut(key).and_then(Value::as_array_mut) {
                let before = items.len();
                items.retain(|item| {
                    !item
                        .get("code")
                        .and_then(Value::as_str)
                        .is_some_and(|code| code.starts_with("wsl_"))
                });
                scrubbed |= items.len() != before;
            }
        }
    }
    if scrubbed {
        match serde_json::to_string(&value) {
            Ok(scrubbed) if text.ends_with('\n') => format!("{scrubbed}\n"),
            Ok(scrubbed) => scrubbed,
            Err(_) => text.to_owned(),
        }
    } else {
        text.to_owned()
    }
}

/// Cut the host-global `poolSlices` count out of a doctor report.
/// String surgery keeps every other byte (and the key order) intact;
/// poolSlices is flat by construction, so the first closing brace ends
/// it. When the cut is not valid JSON anymore the original stays, so a
/// future nested value fails loudly instead of corrupting.
fn scrub_pool_slices(stdout: &str) -> String {
    let key = "\"poolSlices\":{";
    let (Some(start), rest) = (stdout.find(key), stdout) else {
        return stdout.to_owned();
    };
    let Some(len) = rest[start + key.len()..].find('}') else {
        return stdout.to_owned();
    };
    let end = start + key.len() + len + 1;
    let mut cut = stdout.to_owned();
    if cut.as_bytes().get(end) == Some(&b',') {
        cut.replace_range(start..end + 1, "");
    } else if start > 0 && cut.as_bytes()[start - 1] == b',' {
        cut.replace_range(start - 1..end, "");
    } else {
        cut.replace_range(start..end, "");
    }
    if serde_json::from_str::<Value>(&cut).is_ok() {
        cut
    } else {
        stdout.to_owned()
    }
}

fn capture(route: &[String], args: &[&str], minimal: bool) -> Value {
    let temp = tempfile::Builder::new()
        .prefix("wefton golden ")
        .tempdir()
        .unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    fs::create_dir(&data).unwrap();
    if route.join(" ") != "backup restore" {
        fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        fs::create_dir_all(data.join("sandbox")).unwrap();
        fs::write(
            data.join("sandbox/authority.json"),
            r#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
        )
        .unwrap();
    }
    fs::create_dir(root.join("home")).unwrap();
    match (minimal, route.join(" ").as_str()) {
        (true, "doctor") => {
            let rustup = root.join("home/.rustup");
            let toolchain = rustup.join("toolchains/stable-golden");
            fs::create_dir_all(toolchain.join("lib/rustlib")).unwrap();
            fs::create_dir(toolchain.join("bin")).unwrap();
            fs::write(
                rustup.join("settings.toml"),
                "default_toolchain = \"stable-golden\"",
            )
            .unwrap();
            for tool in ["cargo", "rustc"] {
                wefton_testkit::exec_fixture::write_executable(
                    &toolchain.join("bin").join(tool),
                    b"#!/bin/sh\nexit 127\n",
                    0o755,
                )
                .unwrap();
            }
        }
        (true, "project open") => prepare_project(&root, &data),
        (true, "backup create") => prepare_backup(&root),
        (true, "backup restore") => {
            prepare_backup(&root);
            let source = root.join("source");
            fs::create_dir(&source).unwrap();
            let mut argv = vec!["backup".into(), "create".into()];
            argv.extend(expand_args(&root, minimal_args("backup create")));
            let setup = run(&root, &source, &argv);
            assert!(
                setup.status.success(),
                "prepare backup for restore: {}",
                String::from_utf8_lossy(&setup.stderr)
            );
        }
        _ => {}
    }
    let mut argv = route.to_vec();
    argv.extend(expand_args(&root, args));
    let output = run(&root, &data, &argv);
    let mut stdout = normalize(output.stdout, &root);
    if route == ["uninstall"] {
        let exe = Path::new(env!("CARGO_BIN_EXE_wefton"))
            .canonicalize()
            .unwrap();
        stdout = stdout.replace(
            &format!("Left alone: {} (", exe.display()),
            "Left alone: <WEFTON> (",
        );
    }
    json!({
        "args": args,
        "exit": output.status.code().unwrap(),
        "stderr": normalize(output.stderr, &root),
        "stdout": stdout,
    })
}

fn is_volatile(command: &str) -> bool {
    matches!(
        command.split_whitespace().next(),
        Some("library" | "context")
    )
}

fn snapshot(route: &[String]) -> String {
    let command = route.join(" ");
    let invalid: &[&str] = if matches!(route[0].as_str(), "batch" | "context" | "setup") {
        &["--data-dir"]
    } else {
        &["--golden-unknown-option"]
    };
    let mut minimal = capture(route, minimal_args(&command), true);
    if route == ["doctor"] {
        // The run-slice count is host-global: cut it so the golden does
        // not depend on how many slices stand on the recording host. The
        // count itself is covered by the doctor test.
        if let Some(stdout) = minimal.get("stdout").and_then(|stdout| stdout.as_str()) {
            minimal["stdout"] = Value::String(scrub_pool_slices(stdout));
        }
    }
    let mut value = json!({
        "help": capture(route, &["--help"], false),
        "minimal": minimal,
        "invalid": capture(route, invalid, false),
    });
    if route == ["setup"] {
        value["sign_in"] = capture(
            route,
            &["--operation", "login-terminal", "--runtime", "openai.codex"],
            false,
        );
    }
    if is_volatile(&command) {
        value["volatile"] = json!("udb");
    }
    serde_json::to_string_pretty(&value).unwrap() + "\n"
}

fn unified_diff(expected: &str, actual: &str) -> String {
    let mut expected_file = tempfile::NamedTempFile::new().unwrap();
    expected_file.write_all(expected.as_bytes()).unwrap();
    let mut actual_file = tempfile::NamedTempFile::new().unwrap();
    actual_file.write_all(actual.as_bytes()).unwrap();
    let output = Command::new("diff")
        .args(["-u", "--label", "expected", "--label", "actual"])
        .arg(expected_file.path())
        .arg(actual_file.path())
        .output()
        .expect("run diff -u");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn expected_for_build(mut expected: String, route: &str) -> String {
    if matches!(route, "api-route check" | "api-route set") && cfg!(feature = "test-runtime") {
        // A test-runtime build runs the real check/set, which demand
        // --actor; the release stub ("not available yet") never runs there.
        let mut rewritten = expected.replacen("\"exit\": 1,", "\"exit\": 2,", 1);
        let start = "\"stderr\": \"error: not available yet:";
        if let Some(open) = rewritten.find(start) {
            let tail = &rewritten[open + start.len()..];
            if let Some(len) = tail.find("\\n\",") {
                let end = open + start.len() + len + "\\n\",".len();
                rewritten.replace_range(
                    open..end,
                    "\"stderr\": \"error: missing input: actor (--actor human:<your name>)\\n\",",
                );
            }
        }
        return rewritten;
    }
    if route == "agent spawn" && cfg!(feature = "stall-zero-a") {
        return expected.replace(
            "error: dispatch_no_runtime: no READY runtime to dispatch to; run setup to make one ready (reason=dispatch_no_runtime)",
            "error: project not found",
        );
    }
    // The file holds the non-pdf answer; a pdf build reads PDF text and
    // only misses scanned pages without pdfium, which the sterile golden
    // folder never has. The pdf-feature gate step compares against this.
    if route == "doctor" && cfg!(feature = "pdf") {
        let off = r#"\"scans\":{\"message\":\"This build does not read PDF files.\",\"message_zh_tw\":\"這個版本不讀取 PDF。\",\"status\":\"off\"}"#;
        let rendered = r#"\"scans\":{\"message\":\"Scanned PDF pages are not read in this version.\",\"message_zh_tw\":\"這個版本不讀取 PDF 的掃描頁面。\",\"status\":\"not_supported\"}"#;
        assert!(expected.contains(off), "doctor golden lost: {off}");
        expected = expected.replace(off, rendered);
    }
    // The file holds the answer of a kernel that can scope abstract sockets.
    if route == "doctor" && !wefton_isolation_backends::desktop_launch::landlock_scoping_available()
    {
        for (scoped, open) in [
            (
                r#"\"abstractSocketScope\":true"#,
                r#"\"abstractSocketScope\":false"#,
            ),
            (
                "loopback servers; abstract-socket services outside the turn such as desktop, session bus and other services of the same user are cut off.",
                "loopback servers and abstract-socket services such as desktop, session bus and other services of the same user on this computer.",
            ),
            (
                "可連上 loopback 伺服器；回合外的抽象 socket 服務（例如桌面、工作階段匯流排及同一使用者的其他服務）已被隔離。",
                "可連上這台電腦的 loopback 伺服器，以及桌面、工作階段匯流排等同一使用者的其他抽象 socket 服務。",
            ),
            (
                r#"\"canary\":{\"checks\":[],\"elapsed_ms\":0,\"ran\":false,\"skipped\":true},"#,
                r#"\"abstractSocketWarning\":{\"abstractSocketScope\":false,\"message\":\"This kernel lacks Landlock abstract-socket scoping (before Linux 6.12, e.g. 6.6/6.8): shared-network sandboxes (Full-network turns, Full-network browsers, networked tool servers, usage queries, tier-2 runs, reviewed runtime probes, networked login probes) can reach host abstract Unix sockets (X server, desktop services); set project network to none or use Linux 6.12+.\",\"message_zh_tw\":\"此核心缺少 Landlock 抽象 socket 隔離（低於 Linux 6.12，例如 6.6/6.8）：共用網路的沙盒（完整網路的回合、完整網路瀏覽器、連網工具伺服器、用量查詢、tier-2 執行、已審查執行環境探測、連網登入探測）可連上主機的抽象 Unix socket（X 伺服器、桌面服務）；請將專案網路設為 none 或改用 Linux 6.12 以上核心。\"},\"canary\":{\"checks\":[],\"elapsed_ms\":0,\"ran\":false,\"skipped\":true},"#,
            ),
        ] {
            assert!(expected.contains(scoped), "doctor golden lost: {scoped}");
            expected = expected.replace(scoped, open);
        }
        return expected;
    }
    if !matches!(route, "status" | "version") {
        return expected;
    }
    const NO_SOURCE: &str = r#"  "note": "version only (not a git checkout, no archive info)""#;
    let json_fragment = |text: &str| {
        let quoted = serde_json::to_string(text).unwrap();
        quoted[1..quoted.len() - 1].to_owned()
    };
    let field = if let (Some(commit), Some(describe)) = (
        option_env!("WEFTON_BUILD_COMMIT"),
        option_env!("WEFTON_BUILD_DESCRIBE"),
    ) {
        Some(format!(
            "  \"git\": {{\n    \"describe\": {},\n    \"commit\": {}\n  }}",
            json!(describe),
            json!(commit),
        ))
    } else if let Some(archive) = option_env!("WEFTON_BUILD_ARCHIVE")
        .and_then(wefton_cli::cli_version_status::parse_build_info)
    {
        let tag = archive
            .tag
            .map(|tag| format!("    \"tag\": {},\n", json!(tag)))
            .unwrap_or_default();
        Some(format!(
            "  \"sourceArchive\": {{\n    \"commit\": {},\n{tag}    \"date\": {}\n  }}",
            json!(archive.commit),
            json!(archive.date),
        ))
    } else {
        None
    };
    if let Some(field) = field
        && let Some(start) = expected.find(&json_fragment(NO_SOURCE))
    {
        expected.replace_range(
            start..start + json_fragment(NO_SOURCE).len(),
            &json_fragment(&field),
        );
    }
    expected
}

/// The doctor's runner supervision block names this host's user manager
/// and linger state, so its values cannot be pinned; the golden pins its
/// presence (a missing block still fails), the stayup behavior tests pin
/// the values on a real manager.
fn normalize_doctor_supervision(text: &str) -> String {
    let needle = "\\\"runnerSupervision\\\":{";
    let Some(start) = text.find(needle) else {
        return text.to_string();
    };
    let mut depth = 1u32;
    let mut end = start + needle.len();
    let bytes = text.as_bytes();
    let mut index = end;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 1,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    end = index + 1;
                    break;
                }
            }
            _ => {}
        }
        index += 1;
    }
    if depth != 0 {
        return text.to_string();
    }
    let mut out = text.to_string();
    out.replace_range(start..end, "\\\"runnerSupervision\\\":\\\"<host>\\\"");
    // Keep the machine source and the field in the snapshot. Only the
    // CPU/RAM-dependent count varies between hosts.
    regex::Regex::new(r"runner\.maxConcurrent = (?:[4-9]|[1-5][0-9]|6[0-4]) \[machine\]")
        .unwrap()
        .replace(&out, "runner.maxConcurrent = <count> [machine]")
        .into_owned()
}

/// The doctor's desktop block depends on this host's programs (ready, or
/// the missing packages with the install line), so its values cannot be
/// pinned; the golden pins its presence (a missing block still fails),
/// the desktop line tests pin both values without the host.
fn normalize_doctor_desktop(text: &str) -> String {
    let needle = "\\\"desktop\\\":{";
    let Some(start) = text.find(needle) else {
        return text.to_string();
    };
    let mut depth = 1u32;
    let mut end = start + needle.len();
    let bytes = text.as_bytes();
    let mut index = end;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 1,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    end = index + 1;
                    break;
                }
            }
            _ => {}
        }
        index += 1;
    }
    if depth != 0 {
        return text.to_string();
    }
    let mut out = text.to_string();
    out.replace_range(start..end, "\\\"desktop\\\":\\\"<machine>\\\"");
    // Only the complete optional package advisory varies with this host.
    out.replacen(
        r#",\"ubuntuInstall\":\"sudo apt update && sudo apt install git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core\""#,
        "",
        1,
    )
}

fn check_snapshot(file: &Path, route: &str, actual: &str, record: bool) -> Result<(), String> {
    if record && !(cfg!(feature = "stall-zero-a") && route == "agent spawn") {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        if route == "doctor" {
            fs::write(
                file,
                normalize_doctor_desktop(&normalize_doctor_supervision(actual)),
            )
            .unwrap();
        } else {
            fs::write(file, actual).unwrap();
        }
        return Ok(());
    }
    let expected = fs::read_to_string(file).map_err(|error| {
        format!(
            "missing or unreadable golden for registered command {route}: {}: {error}",
            file.display()
        )
    })?;
    let expected = expected_for_build(expected, route);
    let (expected, actual) = if route == "doctor" {
        (
            normalize_doctor_desktop(&normalize_doctor_supervision(&expected)),
            normalize_doctor_desktop(&normalize_doctor_supervision(actual)),
        )
    } else {
        (expected, actual.to_string())
    };
    if expected == actual {
        return Ok(());
    }
    let diff = unified_diff(&expected, &actual);
    if is_volatile(route) {
        let mut diagnostics = io::stderr().lock();
        writeln!(diagnostics, "volatile udb golden changed: {route}\n{diff}").unwrap();
        return Ok(());
    }
    Err(format!("{route}:\n{diff}"))
}

/// The snapshots of commands that only Windows registers.
fn kept_for_windows(path: &Path) -> bool {
    !cfg!(windows)
        && (path.ends_with("login/revoke.json") || path.ends_with("login/revoke/codex.json"))
}

/// The snapshot of every route, in the routes' order. Each one has its own
/// folder and environment, so several are taken at a time.
fn snapshots(paths: &BTreeSet<Vec<String>>) -> Vec<String> {
    let paths: Vec<_> = paths.iter().collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let taken: Vec<_> = paths.iter().map(|_| std::sync::OnceLock::new()).collect();
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                loop {
                    let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(route) = paths.get(at) else { break };
                    taken[at].set(snapshot(route)).unwrap();
                }
            });
        }
    });
    taken
        .into_iter()
        .map(|one| one.into_inner().expect("every route was taken"))
        .collect()
}

/// Takes over 10 s one route at a time: every route starts the installed
/// program at least three times.
#[test]
fn installed_cli_golden() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/golden");
    let record = std::env::var("WEFTON_GOLDEN").as_deref() == Ok("record");
    let mut failures = Vec::new();
    let paths = registered_paths();
    let expected_files: BTreeSet<_> = paths.iter().map(|route| golden_path(&dir, route)).collect();
    if !record && dir.is_dir() {
        let mut dirs = vec![dir.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|ext| ext == "json")
                    && !expected_files.contains(&path)
                    && !kept_for_windows(&path)
                {
                    failures.push(format!(
                        "golden has no registered command: {}",
                        path.display()
                    ));
                }
            }
        }
    }
    for (route, actual) in paths.iter().zip(snapshots(&paths)) {
        let command = route.join(" ");
        let file = golden_path(&dir, route);
        if let Err(error) = check_snapshot(&file, &command, &actual, record) {
            failures.push(error);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn missing_registered_snapshot_names_the_command() {
    let temp = tempfile::tempdir().unwrap();
    let route = registered_paths().into_iter().next().unwrap();
    let command = route.join(" ");
    let actual = capture(&route, &["--help"], false).to_string();
    let error = check_snapshot(&golden_path(temp.path(), &route), &command, &actual, false)
        .expect_err("missing registered snapshot must fail compare");
    assert!(error.contains(&format!("registered command {command}")));
}

#[test]
fn scrub_cuts_the_pool_slice_count_and_keeps_the_rest() {
    let report =
        "{\"ok\":true,\"poolSlices\":{\"count\":51,\"message\":\"m\",\"message_zh_tw\":\"z\"}}\n";
    assert_eq!(scrub_pool_slices(report), "{\"ok\":true}\n");
    let report = "{\"poolSlices\":{\"count\":51},\"ok\":true}\n";
    assert_eq!(scrub_pool_slices(report), "{\"ok\":true}\n");
    let report = "{\"ok\":true}\n";
    assert_eq!(scrub_pool_slices(report), report);
}

#[test]
fn scrub_removes_wsl_volatile_parts_and_keeps_the_rest() {
    // A systemd-less WSL2 report: the wsl object and the wsl_* step go,
    // the vendor step and the trailing newline stay.
    let report = "{\"human_steps\":[{\"code\":\"wsl_systemd_off\",\"detail\":\"x\"},{\"code\":\"vendor_sign_in\",\"detail\":\"y\"}],\"ok\":true,\"platform_faults\":[],\"wsl\":{\"detected\":true,\"memoryMiB\":4096,\"systemd\":false,\"version\":2}}\n";
    let scrubbed = scrub_wsl_volatile(report);
    let value: Value = serde_json::from_str(&scrubbed).unwrap();
    assert!(value.get("wsl").is_none(), "{scrubbed}");
    assert_eq!(
        value["human_steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["code"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["vendor_sign_in"],
        "{scrubbed}"
    );
    assert!(scrubbed.ends_with('\n'), "{scrubbed:?}");
    // Anything without WSL content, JSON or not, is byte-identical.
    assert_eq!(scrub_wsl_volatile("{\"ok\":true}\n"), "{\"ok\":true}\n");
    assert_eq!(scrub_wsl_volatile("plain text\n"), "plain text\n");
    assert_eq!(scrub_wsl_volatile("not json { wsl_"), "not json { wsl_");
}

#[test]
fn record_rewrites_and_compare_detects_only_non_normalized_changes() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("test.json");
    let route = ["backup".into(), "create".into()];
    let backup_stdout = || {
        let capture = capture(&route, minimal_args("backup create"), true);
        assert_eq!(capture["exit"], 0);
        capture["stdout"].as_str().unwrap().to_owned()
    };
    let first = backup_stdout();
    let second = backup_stdout();
    fs::write(&file, "old").unwrap();
    check_snapshot(&file, "test", &first, true).unwrap();
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .starts_with("created backup: <DATA>/backup")
    );
    check_snapshot(&file, "test", &second, false).unwrap();
    let changed = first.replace("<DATA>/backup", "<DATA>/other");
    let error = check_snapshot(&file, "test", &changed, false).unwrap_err();
    assert!(error.contains("--- expected\n+++ actual\n@@"));
    assert!(error.contains("-created backup: <DATA>/backup"));
    assert!(error.contains("+created backup: <DATA>/other"));
}

#[test]
fn installed_help_flag_contract() {
    let mut missing = Vec::new();
    for (route, options) in [
        (
            ["agent", "spawn"],
            &[" --name <name>", " [--task-title <title>]"][..],
        ),
        (["project", "open"], &[" [--repo <path>]"]),
        (["session", "run"], &[" --agent <agentId>"]),
        (["task", "report"], &[" [--summary <text>]"]),
    ] {
        let text = installed_help(&route, "en");
        let prefix = route.join(" ");
        let line = text.lines().find(|line| line.starts_with(&prefix)).unwrap();
        for option in options {
            if !line.contains(option) {
                missing.push(format!("{prefix}: missing {option:?} in {line:?}"));
            }
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

fn installed_help(route: &[&str], lang: &str) -> String {
    let temp = tempfile::tempdir().unwrap();
    let mut command = isolated_command(
        env!("CARGO_BIN_EXE_wefton"),
        temp.path(),
        &temp.path().join("data"),
    );
    command.args(route).arg("--help").env("WEFTON_LANG", lang);
    let output = help_output(&mut command);
    assert_eq!(output.status.code(), Some(0), "{route:?}");
    assert!(output.stderr.is_empty(), "{route:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn installed_optimizer_help_next_command_shows_advice() {
    for lang in ["en", "zh-TW"] {
        let help = installed_help(&["optimize"], lang);
        let mut lines = help.lines();
        let next = lines.find(|line| line.starts_with("Next:")).unwrap();
        assert!(next.contains("paired tests are inactive") && next.contains("成對測試尚未啟用"));
        let args = lines
            .next()
            .unwrap()
            .trim()
            .strip_prefix("wefton ")
            .unwrap();
        assert!(args.starts_with("optimize status "), "{args}");
        assert!(!help.contains("wefton optimize run "));

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        fs::create_dir(&data).unwrap();
        let mut command = isolated_command(env!("CARGO_BIN_EXE_wefton"), tmp.path(), &data);
        command
            .args(args.split_whitespace())
            .env("WEFTON_LANG", lang);
        let output =
            harness::ext::run_command_timeout(&mut command, Duration::from_secs(35)).unwrap();
        assert!(output.status.success(), "{lang}: {output:?}");
        let advice = String::from_utf8(output.stdout).unwrap();
        assert!(
            advice.contains("Paired tests are not active") && advice.contains("成對測試尚未啟用"),
            "{advice}"
        );
    }
}

#[test]
fn installed_help_lists_registered_commands() {
    let top = installed_help(&[], "en");
    for route in wefton_feature_ports::commands::catalog::GROUPS
        .iter()
        .flat_map(|group| group.routes)
        .filter(|route| {
            route
                .about
                .is_some_and(|about| about.contains("(experimental)"))
        })
    {
        let line = top
            .lines()
            .find(|line| line.starts_with(&format!("{} ", route.route)))
            .unwrap_or_else(|| panic!("installed help omits {}", route.route));
        assert!(line.contains("（實驗中）"), "{}: {line}", route.route);
    }
    for route in registered_paths() {
        if route.len() == 1 {
            assert!(
                top.lines()
                    .any(|line| line.split_whitespace().next() == Some(route[0].as_str())),
                "top-level help omits {}",
                route[0]
            );
        }
    }
    assert!(top.lines().any(|line| line.starts_with("session run ")));
    let session_run = installed_help(&["session", "run"], "en");
    assert!(session_run.contains("--agent <agentId>"));
}

#[test]
fn installed_help_matches_parser_flag_table() {
    use wefton_feature_ports::commands::flags::{INSTALLED_ROUTES, positional_synopsis};

    // Both passes use the same isolated environment. Only reuse validated
    // help for identical arguments and language within this test.
    let paths = registered_paths();
    let mut help = BTreeMap::new();
    let mut requests = paths.len();
    for path in &paths {
        let words = path.iter().map(String::as_str).collect::<Vec<_>>();
        let name = path.join(" ");
        let text = installed_help(&words, "en");
        assert!(
            text.lines().skip(1).all(|line| !line.contains("[options]")),
            "{name}: help still contains a generic options placeholder"
        );
        assert!(
            INSTALLED_ROUTES.iter().any(|(route, _)| {
                *route == name
                    || route
                        .strip_prefix(&name)
                        .is_some_and(|tail| tail.starts_with(' '))
            }),
            "{name}: no matching flag declaration"
        );
        help.insert((words, "en"), text);
    }

    for &(route, flags) in INSTALLED_ROUTES.iter() {
        let words = route.split_whitespace().collect::<Vec<_>>();
        if !paths.contains([words[0].to_owned()].as_slice()) {
            continue;
        }
        let windows_only = wefton_feature_ports::commands::catalog::route(route)
            .is_some_and(|spec| spec.windows_only);
        if windows_only && !cfg!(windows) {
            continue;
        }
        for (lang, heading) in [("en", "Usage:"), ("zh-TW", "用法：")] {
            requests += 1;
            let text = help
                .entry((words.clone(), lang))
                .or_insert_with(|| installed_help(&words, lang));
            assert!(text.starts_with(heading), "{lang}: {text}");
            let args = text
                .lines()
                .find_map(|line| line.strip_prefix(route))
                .unwrap_or_else(|| panic!("{route}: command missing from {text:?}"));
            let synopsis = args.split_once(" / ").map_or(args, |(args, _)| args);
            let expanded = synopsis.replace(
                "(--task <id> [--integration-ref <ref>] [--version <n>] | --batch <id> --version <n> --expect-tip <oid>)",
                "[--version <n>] [--task <id>] [--integration-ref <ref>] [--batch <id>] [--expect-tip <oid>]",
            );
            let mut shown = expanded.split_whitespace();
            if let Some(positional) = positional_synopsis(route) {
                for word in positional.split_whitespace() {
                    assert_eq!(shown.next(), Some(word), "{route}");
                }
            }
            for flag in flags {
                if route == "setup" && flag.name == "variant" {
                    assert!(!text.contains("--variant"), "{lang}: {text}");
                    continue;
                }
                // Only pending repairs take these options. Keep the ordinary
                // synopsis pasteable and check their typed detail lines instead.
                if route == "task return" && matches!(flag.name, "to" | "base") {
                    let pattern = format!("--{} <{}>", flag.name, flag.value.unwrap());
                    assert!(
                        text.lines().any(|line| line.contains(&pattern)
                            && (line.contains("pending repair only")
                                || line.contains("僅限待決修補"))),
                        "{text}"
                    );
                    continue;
                }
                let expected_name = match (flag.required, flag.value) {
                    (true, _) => format!("--{}", flag.name),
                    (false, Some(_)) => format!("[--{}", flag.name),
                    (false, None) => format!("[--{}]", flag.name),
                };
                assert_eq!(
                    shown.next(),
                    Some(expected_name.as_str()),
                    "{route}: {synopsis}"
                );
                if let Some(value) = flag.value {
                    let expected_value = if flag.required {
                        format!("<{value}>")
                    } else {
                        format!("<{value}>]")
                    };
                    assert_eq!(
                        shown.next(),
                        Some(expected_value.as_str()),
                        "{route}: {synopsis}"
                    );
                }
            }
            assert!(shown.next().is_none(), "{route}: extra flags in {synopsis}");
        }
    }
    eprintln!(
        "checked {requests} help requests with {} installed processes",
        help.len()
    );
}

#[test]
fn linux_first_run_names_installed_commands() {
    let readme = include_str!("../../../../README.md");
    let (_, linux) = readme.split_once("<!-- WALK: setup -->").unwrap();
    let commands = linux
        .split_once("```sh\n")
        .and_then(|(_, block)| block.split_once("```"))
        .map(|(commands, _)| commands)
        .unwrap();
    let routes: &[&[&str]] = &[&["setup"]];
    let mut steps = commands.lines();
    for route in routes {
        let step = steps.next().unwrap().split_whitespace().collect::<Vec<_>>();
        assert_eq!(step[0], "wefton");
        assert!(
            step[1..].starts_with(route),
            "wrong first-run step: {step:?}"
        );
        let help = installed_help(route, "en");
        assert!(help.lines().any(|line| line.starts_with(&route.join(" "))));
    }
    assert!(steps.next().is_none());
}

#[test]
fn waive_checks_unknown_flag_names_its_supported_options() {
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["task", "waive-checks", "--golden-unknown-option"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("task waive-checks accepts: --project --actor --reason --data-dir"),
        "{stderr}"
    );
}

#[test]
fn installed_help_explains_guide_copy_and_tool_approval() {
    let setup = installed_help(&["setup"], "en");
    assert!(
        setup.contains("--overwrite: unavailable in this release"),
        "{setup}"
    );
    assert!(setup.contains("此版本不支援覆寫"), "{setup}");
    let decide = installed_help(&["mcp-server", "decide"], "zh-TW");
    assert!(
        decide.contains("A person can approve their own proposal"),
        "{decide}"
    );
    assert!(decide.contains("代理不能裁決自己的提案"), "{decide}");
    assert!(
        decide.contains("wefton mcp-server decide <id> --principal"),
        "{decide}"
    );
}
