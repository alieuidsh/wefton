//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::ext::run_command_timeout;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

#[test]
fn real_iso_d06_acceptance_doctor_launch_applies_controls() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    fs::create_dir(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let bwrap = root.path().join("bwrap");
    fs::write(
        &bwrap,
        r#"#!/bin/sh
printf '%s\n' "$@" > "${0%/*}/argv" || exit 125
cat /proc/self/cgroup > "${0%/*}/cgroup" || exit 125
exec /usr/bin/bwrap "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&bwrap, fs::Permissions::from_mode(0o700)).unwrap();

    let mut command = crate::harness::ext::wefton_command();
    command
        .args(["doctor", "--data-dir"])
        .arg(data)
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("HOME", root.path())
        .env("PATH", format!("{}:/usr/bin:/bin", root.path().display()))
        .env("WEFTON_CANARY_CONNECT", "127.0.0.1:9")
        .current_dir(root.path());
    let output = run_command_timeout(&mut command, Duration::from_secs(45)).unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let report: serde_json::Value = serde_json::from_str(
        stdout
            .lines()
            .rev()
            .find(|line| line.starts_with('{'))
            .unwrap(),
    )
    .unwrap();
    let canary = &report["canary"];
    let warning = canary.get("cgroup_warning").expect("missing cgroup status");
    let stderr = String::from_utf8(output.stderr).unwrap();
    let count = stderr
        .matches("warning: bubblewrap launch without retained cgroup controls (N01)")
        .count();
    assert_eq!(count, 0);
    if canary["ran"] != true {
        // A canary that did not run must fail closed, and the one reason
        // this test accepts is the missing scope: any other reason (a probe
        // that ran out of time) is reported as what it is.
        assert_eq!(report["ok"], false, "{report}");
        let faults = report["platform_faults"]
            .as_array()
            .expect("platform faults");
        assert!(
            faults
                .iter()
                .any(|fault| fault["code"] == "sandbox_user_scope_unavailable"),
            "the canary did not run, and not for a missing scope: {report}"
        );
        assert!(
            warning
                .as_str()
                .unwrap()
                .contains("sandbox_user_scope_unavailable"),
            "{report}"
        );
        return;
    }
    assert_eq!(canary["ran"], true, "{report}");
    let argv = fs::read_to_string(root.path().join("argv")).unwrap();
    let argv: Vec<_> = argv.lines().collect();
    assert!(argv.contains(&"--new-session"), "missing --new-session");
    assert!(
        argv.windows(2)
            .any(|args| args[0] == "--seccomp" && args[1].parse::<u32>().is_ok_and(|fd| fd >= 3)),
        "missing --seccomp descriptor"
    );

    let group = fs::read_to_string(root.path().join("cgroup")).unwrap();
    let caller = fs::read_to_string("/proc/self/cgroup").unwrap();
    assert!(warning.is_null(), "{report}");
    assert!(
        group
            .lines()
            .any(|line| line.starts_with("0::/") && line.ends_with(".scope"))
    );
    assert_ne!(group, caller, "doctor did not enter a distinct user scope");
}
