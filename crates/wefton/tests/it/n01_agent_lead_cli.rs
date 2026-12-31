#![cfg(target_os = "linux")]

use std::process::Output;

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

fn run(dir: &std::path::Path, args: &[&str]) -> Output {
    crate::harness::ext::wefton_command()
        .env("WEFTON_LANG", "en")
        .args(args)
        .arg("--data-dir")
        .arg(dir)
        .output()
        .unwrap()
}

#[test]
fn agent_group_routes_lead() {
    let dir = tempfile::tempdir().unwrap();
    let output = run(
        dir.path(),
        &[
            "agent",
            "lead",
            "--project",
            PROJECT,
            "--agent",
            "leader-1",
            "--actor",
            "agent:leader-1",
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_ne!(output.status.code(), Some(3), "{stderr}");
    assert!(!stderr.contains("not built"), "{stderr}");
    assert!(stderr.contains("unknown agent subcommand"), "{stderr}");
    assert!(stderr.contains("project open takes the lead"), "{stderr}");
    assert!(
        output.status.code().is_some_and(|code| code != 0),
        "an agent actor is refused: {stderr}"
    );

    let output = run(dir.path(), &["agent", "bogus"]);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        !stderr.contains("lead"),
        "the valid subcommands omit lead: {stderr}"
    );
}

#[test]
fn lead_agent_lead_removed_hint_zh_tw() {
    let dir = tempfile::tempdir().unwrap();
    let output = crate::harness::ext::wefton_command()
        .env("WEFTON_LANG", "zh-TW")
        .args(["agent", "lead", "--data-dir"])
        .arg(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.code().is_some_and(|code| code != 0),
        "{stderr}"
    );
    assert!(stderr.contains("project open 會接手領導"), "{stderr}");
}
