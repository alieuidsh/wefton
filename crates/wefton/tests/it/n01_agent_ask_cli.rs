#![cfg(target_os = "linux")]

use std::process::Output;

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

fn run(dir: &std::path::Path, args: &[&str]) -> Output {
    crate::harness::ext::wefton_command()
        .args(args)
        .arg("--data-dir")
        .arg(dir)
        .output()
        .unwrap()
}

#[test]
fn agent_group_routes_ask() {
    let dir = tempfile::tempdir().unwrap();
    let output = run(
        dir.path(),
        &[
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--agent",
            "worker-1",
            "--task",
            "task_1",
            "--task-text",
            "x",
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_ne!(output.status.code(), Some(3), "{stderr}");
    assert!(!stderr.contains("not built"), "{stderr}");
    assert!(!stderr.contains("unknown agent subcommand"), "{stderr}");
    assert!(
        output.status.code().is_some_and(|code| code != 0),
        "no such agent: {stderr}"
    );

    let output = run(dir.path(), &["agent", "bogus"]);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("ask"),
        "the valid subcommands name ask: {stderr}"
    );
}
