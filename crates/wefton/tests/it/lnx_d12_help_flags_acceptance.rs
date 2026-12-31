//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::time::Duration;

fn help(route: &[&str], language: &str) -> String {
    let root = tempfile::tempdir().unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.path())
        .env("WEFTON_DATA_DIR", root.path().join("data"))
        .env("WEFTON_LANG", language)
        .current_dir(root.path())
        .args(route)
        .arg("--help");
    let result =
        crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(35)).unwrap();
    assert_eq!(result.status.code(), Some(0));
    String::from_utf8(result.stdout).unwrap()
}

#[test]
fn installed_flags_match_command_syntax() {
    for (route, flags) in [
        (
            &["agent", "spawn"][..],
            &["--name <name>", "--task-title <title>"][..],
        ),
        (&["project", "open"][..], &["--repo <path>"][..]),
        (&["session", "run"][..], &["--agent <agentId>"][..]),
        (&["task", "report"][..], &["--summary <text>"][..]),
    ] {
        for language in ["en", "zh-TW"] {
            let text = help(route, language);
            for flag in flags {
                assert!(text.contains(flag), "{route:?}: {text}");
            }
        }
    }
}

#[test]
fn installed_top_level_shows_session_and_version() {
    for language in ["en", "zh-TW"] {
        let text = help(&[], language);
        assert!(
            text.lines().any(|line| line.starts_with("session run ")),
            "{text}"
        );
        assert!(
            text.lines().any(|line| line.starts_with("version ")),
            "{text}"
        );
    }
}

#[test]
fn home_changes_advertise_json_output() {
    for route in [&["home", "open"][..], &["home", "close"][..]] {
        for language in ["en", "zh-TW"] {
            let text = help(route, language);
            assert!(text.contains("--json"), "{route:?}: {text}");
        }
    }
}
