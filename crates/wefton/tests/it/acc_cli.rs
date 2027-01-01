//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

#[test]
fn cli_status_reports_on_temp_data_dir() {
    let h = harness::Prod::new();
    let out = h.run_cli(&["status"]);
    assert!(
        out.status.success(),
        "status succeeds: {}",
        out.stderr_str()
    );
    let value: serde_json::Value =
        serde_json::from_str(&out.stdout_str()).expect("status prints JSON");
    assert!(value.get("version").is_some(), "status carries version");
    eprintln!("status version: {}", value["version"]);
}

#[test]
fn cli_version_names_the_browser_build_state() {
    // The test binary is the main-workspace build, so it says it has no
    // browser; the published program with the engine names it instead
    // (proven on the installed release binary, not here).
    let binary = env!("CARGO_BIN_EXE_wefton");
    let out = wefton_testkit::command_from(binary)
        .arg("version")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "version succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains("browser not built in"),
        "version says the test binary has no browser: {stdout}"
    );
    let out = wefton_testkit::command_from(binary)
        .args(["version", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "version --json succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let value: serde_json::Value =
        serde_json::from_str(&stdout).expect("version --json prints JSON");
    assert_eq!(value["browser"]["builtIn"], false, "{value}");
}

#[test]
#[rustfmt::skip]
fn cli_example_status_carries_version() {
    let h = harness::Prod::new();
    let out = h.run_cli(&["status"]);
    let value: serde_json::Value = serde_json::from_str(&out.stdout_str()).expect("status prints JSON");
    assert!(out.status.success(), "status succeeds: {}", out.stderr_str());
    assert!(value.get("version").is_some(), "status carries version");
}

#[test]
fn cli_usage_error_is_reported() {
    let h = harness::Prod::new();

    let out = h.run_cli(&["bogus-command"]);
    assert!(
        !out.status.success(),
        "unknown command fails, stdout: {}",
        out.stdout_str()
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "production dispatch reports usage error, stderr: {}",
        out.stderr_str()
    );
    assert!(
        out.stderr_str()
            .contains("unknown command: bogus-command / 未知指令：bogus-command"),
        "production unknown-command refusal: {}",
        out.stderr_str()
    );
}

fn usage_stderr(lang: Option<&str>, args: &[&str]) -> String {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("data")).unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command.env_clear().args(args);
    command.env("PATH", "/usr/bin:/bin");
    command.env("HOME", root.join("home"));
    command.env("WEFTON_DATA_DIR", root.join("data"));
    if let Some(lang) = lang {
        command.env("WEFTON_LANG", lang);
    }
    let timeout = std::time::Duration::from_secs(60);
    let output = crate::harness::ext::run_command_timeout(&mut command, timeout)
        .unwrap_or_else(|error| panic!("execute wefton {args:?}: {error}"));
    assert_eq!(output.status.code(), Some(2));
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn leading_option_examples_run_and_keep_the_data_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("小明's data");
    std::fs::create_dir(&data).unwrap();
    for (lang, marker) in [("en", "for example: "), ("zh-TW", "例如：")] {
        for args in [
            &["--data-dir", data.to_str().unwrap(), "status"][..],
            &["--project", "demo", "runner", "status"],
            &["--actor", "human:op", "task", "list"],
            &["--unknown", "version"],
        ] {
            let stderr = usage_stderr(Some(lang), args);
            let example = stderr.lines().next().unwrap().split_once(marker).unwrap().1;
            let words = shlex::split(example).unwrap();
            assert_eq!(words[0], "wefton", "{stderr}");
            if args[0] == "--data-dir" {
                assert!(words.windows(2).any(|pair| pair == &args[..2]), "{stderr}");
            }
            let mut command = harness::ext::wefton_command();
            command
                .args(&words[1..])
                .env("HOME", &root)
                .env("WEFTON_DATA_DIR", &data)
                .env("WEFTON_LANG", lang);
            let output =
                harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(15))
                    .unwrap();
            assert!(output.status.success(), "{example}: {output:?}");
        }
    }
}

#[test]
fn usage_refusal_is_chinese_under_zh_tw() {
    let stderr = usage_stderr(Some("zh-TW"), &["--bogusflag-zh"]);
    assert!(stderr.contains("必須放在指令詞之後"), "{stderr}");
}

#[test]
fn usage_refusal_stays_english_with_json_under_zh_tw() {
    let stderr = usage_stderr(Some("zh-TW"), &["--bogusflag-zh", "--json"]);
    assert!(stderr.contains("must come after"), "{stderr}");
}

#[test]
fn context_refusal_is_chinese_under_zh_tw() {
    let stderr = usage_stderr(Some("zh-TW"), &["resource", "--data-dir", "x"]);
    assert!(stderr.contains("resource 不接受 --data-dir"), "{stderr}");
}

#[test]
fn context_refusal_stays_english_with_json_under_zh_tw() {
    let stderr = usage_stderr(Some("zh-TW"), &["resource", "--data-dir", "x", "--json"]);
    assert!(stderr.contains("resource does not accept"), "{stderr}");
}
