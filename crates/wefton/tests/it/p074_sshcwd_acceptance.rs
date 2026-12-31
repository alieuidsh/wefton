//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::{fs, path::Path, time::Duration};

fn run_setup_actions(root: &Path, data: &Path) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("WEFTON_DATA_DIR", data)
        .env("TZ", "UTC")
        .env("LANG", "C")
        .current_dir(root)
        .args(["setup", "--operation", "actions"]);
    crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("execute wefton setup --operation actions: {error}"))
}

fn check_setup_actions_without_ssh_cwd(case: &str) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    fs::create_dir(&data).unwrap();
    fs::create_dir(root.join("home")).unwrap();
    let output = run_setup_actions(&root, &data);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{case}: setup --operation actions failed: {stderr}"
    );
    for marker in ["ssh_cwd", "machine_ssh_cwd", "runtime_ssh_cwd"] {
        assert!(
            !stderr.contains(marker),
            "{case}: removed ssh-cwd stub must leave no trace on stderr: {stderr}"
        );
        assert!(
            !stdout.contains(marker),
            "{case}: removed ssh-cwd stub must leave no trace on stdout: {stdout}"
        );
    }
}

#[test]
fn setup_actions_composes_with_no_ssh_cwd_trace() {
    check_setup_actions_without_ssh_cwd("fresh");
}
