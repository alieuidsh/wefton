//! Each command takes only the flags it obeys. A flag
//! the command would silently ignore is refused with a sentence naming
//! the flag.

#![cfg(target_os = "linux")]

use std::path::Path;
use std::process::Output;
use std::time::Duration;

fn wefton(root: &Path, args: &[String]) -> Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("LANG", "C")
        .current_dir(root)
        .args(args);
    crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("execute wefton {args:?}: {error}"))
}

fn refused(output: &Output, args: &[String], flag: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "{args:?} silently took {flag}: exit {}",
        output.status
    );
    assert!(
        stderr.contains(&format!("unknown flag: --{flag}")),
        "{args:?} refusal names {flag}: {stderr}"
    );
}

fn worded(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

#[test]
fn rootdocs_unknown_flag_names_the_flag_in_both_languages() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    std::fs::create_dir(root.join("data")).unwrap();
    for (args, flag) in [
        (worded(&["leader", "status", "--agent", "golden"]), "agent"),
        (worded(&["project", "checks", "show", "--bogus"]), "bogus"),
    ] {
        let output = wefton(&root, &args);
        refused(&output, &args, flag);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("未知旗標：--{flag}")),
            "{args:?}: {stderr}"
        );
    }
    let mut session = worded(&[
        "session",
        "run",
        "--agent",
        "agent-test",
        "--bogus",
        "--data-dir",
    ]);
    session.push(root.join("data").to_string_lossy().into_owned());
    for args in [session, worded(&["version", "--bogus"])] {
        let output = wefton(&root, &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains("未知選項") && stderr.contains("--bogus"),
            "{args:?}: {stderr}"
        );
    }
}

#[test]
fn firstsetup_guide_usage_refusal_is_bilingual() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    std::fs::create_dir(root.join("data")).unwrap();
    let mut args = worded(&["guide", "extra", "--data-dir"]);
    args.push(root.join("data").to_string_lossy().into_owned());
    let output = wefton(&root, &args);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("Unknown guide topic") && stderr.contains("未知的指南主題"),
        "{stderr}"
    );
    for page in wefton_feature_ports::commands::guide::PAGES {
        assert!(
            stderr
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|name| name == page.topic),
            "missing topic {} in {stderr}",
            page.topic
        );
    }
}

#[test]
fn skill_route_rejects_more_than_the_turn_can_link() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    std::fs::create_dir(root.join("data")).unwrap();
    for top in ["8", "9", "10"] {
        let mut args = worded(&[
            "skill",
            "route",
            "--project",
            "missing",
            "--task",
            "test",
            "--top",
            top,
            "--data-dir",
        ]);
        args.push(root.join("data").to_string_lossy().into_owned());
        let output = wefton(&root, &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if top == "8" {
            assert!(!stderr.contains("skill route needs --top"), "{stderr}");
        } else {
            assert!(
                !output.status.success()
                    && stderr.contains("from 1 to 8")
                    && stderr.contains("1 到 8"),
                "{top}: {stderr}"
            );
        }
    }
}

#[test]
fn runner_verbs_refuse_the_flags_they_ignore() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    // (verb, ignored flags): each is refused with a sentence. No project
    // is passed: the refusal comes before anything else runs.
    let cases: &[(&str, &[&str])] = &[
        (
            "status",
            &[
                "interval",
                "once",
                "paused",
                "no-restart",
                "daemon",
                "keep-auto-start",
            ],
        ),
        (
            "stop",
            &[
                "interval",
                "once",
                "paused",
                "no-restart",
                "daemon",
                "since",
            ],
        ),
        ("start", &["once", "since", "keep-auto-start"]),
        ("run", &["interval", "since", "daemon", "keep-auto-start"]),
    ];
    for (verb, flags) in cases {
        for flag in *flags {
            let mut args = worded(&["runner", verb, &format!("--{flag}")]);
            match *flag {
                "interval" => args.push("5".into()),
                "since" => args.push("1".into()),
                _ => {}
            }
            let output = wefton(&root, &args);
            refused(&output, &args, flag);
        }
    }
    // The kept flags still parse: they fail later, never as unknown.
    let output = wefton(
        &root,
        &worded(&["runner", "status", "--project", "golden", "--since", "abc"]),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid since"),
        "status still obeys --since: {stderr}"
    );
    for args in [
        worded(&["runner", "start", "--daemon"]),
        worded(&["runner", "start", "--no-restart"]),
        worded(&["runner", "start", "--paused"]),
        worded(&["runner", "start", "--interval", "5"]),
        worded(&["runner", "run", "--once"]),
        worded(&["runner", "run", "--paused"]),
        worded(&["runner", "run", "--no-restart"]),
        worded(&["runner", "stop", "--keep-auto-start"]),
    ] {
        let output = wefton(&root, &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("unknown flag"),
            "{args:?} keeps its flags: {stderr}"
        );
    }
}

#[test]
fn desktop_verbs_refuse_the_flags_they_ignore() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    let cases: &[(&str, &[&str])] = &[
        ("stop", &["app", "display", "out"]),
        ("tree", &["app", "display", "out"]),
        ("find", &["app", "display", "out"]),
        ("act", &["app", "display", "out"]),
        ("shot", &["app", "display"]),
        ("start", &["out"]),
    ];
    for (verb, flags) in cases {
        for flag in *flags {
            let value = match *flag {
                "app" => "true",
                "display" => "1",
                _ => "/tmp/shot.png",
            };
            let args = worded(&["desktop", verb, &format!("--{flag}"), value]);
            let output = wefton(&root, &args);
            refused(&output, &args, flag);
        }
    }
    // The kept flags still parse: a bad display value is reported, never
    // refused as unknown.
    let output = wefton(&root, &worded(&["desktop", "start", "--display", "abc"]));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--display needs a number"),
        "start still obeys --display: {stderr}"
    );
}

#[test]
fn leader_status_refuses_the_flags_it_ignores() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    for (flag, value) in [("ttl", "5"), ("agent", "golden")] {
        let args = worded(&["leader", "status", &format!("--{flag}"), value]);
        let output = wefton(&root, &args);
        refused(&output, &args, flag);
    }
    // The kept flags still parse: without a project the project is
    // missed, never the flag.
    let output = wefton(
        &root,
        &worded(&["leader", "status", "--actor", "human:golden"]),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("unknown flag"),
        "status keeps --actor: {stderr}"
    );
}
