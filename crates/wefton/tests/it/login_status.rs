//! `wefton login status` through the installed program, with made-up tools and sign-in files.
use std::path::Path;
use std::process::Output;

fn run(home: &Path, bin: &Path, args: &[&str]) -> Output {
    let _ = std::fs::create_dir_all(home);
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .current_dir(home)
        .env_clear()
        .env("PATH", bin)
        .env("HOME", home)
        .env("LANG", "en_US.UTF-8");
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
    command.args(args).output().unwrap()
}

fn tools(output: &Output) -> serde_json::Value {
    assert!(output.status.success(), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    value["tools"].clone()
}

#[test]
fn status_ignores_path_even_with_a_sign_in_file() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let bin = tmp.path().join("bin");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::create_dir(&bin).unwrap();
    for name in ["codex", "antigravity"] {
        wefton_testkit::exec_fixture::write_executable(&bin.join(name), b"#!/bin/sh\n", 0o755)
            .unwrap();
    }
    let status = |json: bool| {
        let mut args = vec!["login", "status", "--data-dir", data.to_str().unwrap()];
        if json {
            args.push("--json");
        }
        run(&home, &bin, &args)
    };
    let first = status(true);
    assert_eq!(tools(&first), serde_json::json!([]));
    // An empty sign-in file is not a sign-in.
    std::fs::write(home.join(".codex/auth.json"), "").unwrap();
    assert_eq!(tools(&status(true)), serde_json::json!([]));
    std::fs::write(home.join(".codex/auth.json"), "made-up-secret-value").unwrap();
    let signed = status(true);
    assert_eq!(tools(&signed), serde_json::json!([]));
    let plain = status(false);
    for output in [&signed, &plain] {
        let all = [output.stdout.as_slice(), &output.stderr].concat();
        assert!(!String::from_utf8_lossy(&all).contains("made-up-secret-value"));
    }
    assert!(!String::from_utf8_lossy(&plain.stdout).contains("codex"));
}

fn write_private_holder(data: &std::path::Path, rel: &str, bytes: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    let logins = data.join("logins");
    let path = logins.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut cur = path.parent().unwrap();
    while cur != data {
        std::fs::set_permissions(cur, std::fs::Permissions::from_mode(0o700)).unwrap();
        cur = cur.parent().unwrap();
    }
    std::fs::write(&path, bytes).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Plant a fetched (not admitted) program so `login status` lists the
/// runtime: presence is a receipt plus its executable, nothing more.
fn plant_fetched(data: &std::path::Path, runtime: &str, program: &str) {
    let dir = data.join("runtimes/fetched").join(runtime).join(format!(
        "0.0.0-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(program), b"#!/bin/sh\n").unwrap();
    let receipt = serde_json::json!({
        "runtime_id": runtime,
        "version": "0.0.0",
        "executable": program,
    });
    std::fs::write(dir.join("fetch-receipt.json"), receipt.to_string()).unwrap();
}

/// `login status --json` shows, per vendor and WITHOUT
/// any part of a token: the way, when the holder changed last, when
/// it says it ends, who holds it now and since when.
#[test]
fn status_json_shows_way_change_end_and_holder_without_a_token() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let bin = tmp.path().join("bin");
    let data = tmp.path().join("data");
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    write_private_holder(
        &data,
        "openai.codex/auth.json",
        br#"{"tokens":{"refresh_token":"made-up-token-1"},"expires_at":1893456000}"#,
    );
    write_private_holder(
        &data,
        "xai.grok/auth.json",
        br#"{"refresh_token":"made-up-token-2","iat":1}"#,
    );
    write_private_holder(
        &data,
        "meta.muse/muse/auth.json",
        br#"{"providers":{"meta":{"api_key":"made-up-key"}}}"#,
    );
    write_private_holder(
        &data,
        "google.agy/antigravity-oauth-token-unified",
        br#"{"refresh_token":"made-up-token-3","expiry":"2030-01-01T00:00:00Z"}"#,
    );
    for (runtime, program) in [
        ("openai.codex", "codex"),
        ("xai.grok", "grok"),
        ("meta.muse", "muse"),
        ("google.agy", "antigravity"),
    ] {
        plant_fetched(&data, runtime, program);
    }
    let output = run(
        &home,
        &bin,
        &[
            "login",
            "status",
            "--data-dir",
            data.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let all = [output.stdout.as_slice(), &output.stderr].concat();
    let text = String::from_utf8_lossy(&all);
    for secret in [
        "made-up-token-1",
        "made-up-token-2",
        "made-up-token-3",
        "made-up-key",
    ] {
        assert!(!text.contains(secret), "no token part is shown: {text}");
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let row = |tool: &str| {
        value["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["tool"] == tool)
            .unwrap_or_else(|| panic!("no row for {tool}: {value}"))
            .clone()
    };
    assert_eq!(row("codex")["way"], "copies");
    assert_eq!(row("codex")["holderEnds"], 1893456000);
    assert!(
        row("codex")["holderChanged"]
            .as_u64()
            .is_some_and(|at| at > 0)
    );
    assert!(row("codex")["holder"].is_null(), "way A has no holder");
    assert_eq!(row("grok")["way"], "copies");
    assert!(row("grok")["holder"].is_null(), "nothing lent yet");
    assert_eq!(row("muse")["way"], "copies");
    assert_eq!(row("agy")["way"], "read only");
    assert_eq!(row("agy")["holderEnds"], 1893456000);
}

#[test]
fn status_ignores_home_tools_without_the_shell_path() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let bin = tmp.path().join("bin");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::create_dir_all(home.join(".local/bin")).unwrap();
    std::fs::create_dir(&bin).unwrap();
    // On PATH there is nothing: the tools live where installers put them.
    wefton_testkit::exec_fixture::write_executable(&home.join("bin/muse"), b"#!/bin/sh\n", 0o755)
        .unwrap();
    wefton_testkit::exec_fixture::write_executable(
        &home.join(".local/bin/grok"),
        b"#!/bin/sh\n",
        0o755,
    )
    .unwrap();
    let output = run(
        &home,
        &bin,
        &[
            "login",
            "status",
            "--data-dir",
            data.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(tools(&output), serde_json::json!([]));
}

#[test]
fn sign_in_of_a_tool_that_was_never_admitted_starts_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let marker = tmp.path().join("started");
    wefton_testkit::exec_fixture::write_executable(
        &bin.join("codex"),
        format!("#!/bin/sh\n: > '{}'\n", marker.display()).as_bytes(),
        0o755,
    )
    .unwrap();
    let data = tmp.path().join("data");
    let out = run(
        tmp.path(),
        &bin,
        &["login", "codex", "--data-dir", data.to_str().unwrap()],
    );
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    // One next step, and it is never admission (that was the circle):
    // a proved copy first, then the login.
    assert!(
        error.contains("wefton setup fetch --runtime openai.codex"),
        "{error}"
    );
    assert!(!marker.exists(), "a program from PATH was started");
}

#[test]
fn a_sandbox_or_a_bound_session_cannot_start_a_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    for (name, value) in [
        ("WEFTON_SANDBOX", "1"),
        ("WEFTON_AGENT", "w1"),
        ("WEFTON_AGENT_ID", "a1"),
        ("WEFTON_PRINCIPAL", "agent:w1"),
    ] {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command
            .current_dir(tmp.path())
            .env_clear()
            .env("HOME", tmp.path())
            .env("LANG", "en_US.UTF-8")
            .env(name, value);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
        let output = command
            .args(["login", "codex", "--data-dir"])
            .arg(tmp.path().join("data"))
            .output()
            .unwrap();
        assert!(!output.status.success());
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("login_human_only"), "{name}: {said}");
        assert!(!said.contains("not admitted"), "{name}: {said}");
    }
}

/// The usage text of `login` comes from the one command table, so both recorded tables
/// must hold the same words for it. The Windows test run cannot be done on every host.
#[test]
fn login_usage_is_the_same_in_both_recorded_tables() {
    let runs = |table: &str| {
        let pattern =
            regex::Regex::new(r#"(?:\\nlogin [a-z]+(?: codex)?(?: \[(?:(?:[^"\\]|\\[^n])*))?)+"#)
                .unwrap();
        let mut found: Vec<String> = pattern
            .find_iter(table)
            .map(|found| found.as_str().to_owned())
            .collect();
        found.sort();
        found.dedup();
        found
    };
    let linux = runs(include_str!("data/commands_table_linux.txt"));
    // Taking a sign-in approval back exists on Windows only.
    let windows = include_str!("data/commands_table_windows.txt");
    let revoke = regex::Regex::new(r#"\\nlogin revoke codex [^\\"]*"#).unwrap();
    let windows = runs(&revoke.replace_all(windows, ""));
    assert!(!linux.is_empty());
    assert_eq!(linux, windows);
}
