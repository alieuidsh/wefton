//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::ext::run_command_timeout;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::process::Command;
use std::time::Duration;

const CHANNEL_BIN: &str = "/run/wefton-worker/bin/wefton";
const CHANNEL_SOCKET: &str = "/run/wefton-worker/cli.sock";

fn sandbox(guest_exe: &str, as_channel_binary: bool) -> (tempfile::TempDir, Command) {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    fs::create_dir(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let home = root.path().join("home");
    fs::create_dir(&home).unwrap();
    let socket = root.path().join("cli.sock");
    let _listener = UnixListener::bind(&socket).expect("fake worker socket binds");
    std::mem::forget(_listener);
    let wefton = env!("CARGO_BIN_EXE_wefton");
    let mut command = wefton_testkit::command_from(bwrap);
    command
        .arg("--die-with-parent")
        .arg("--bind")
        .arg("/")
        .arg("/")
        .arg("--tmpfs")
        .arg("/run")
        .arg("--dir")
        .arg("/run/wefton-worker")
        .arg("--dir")
        .arg("/run/wefton-worker/bin")
        .arg("--ro-bind")
        .arg(&socket)
        .arg(CHANNEL_SOCKET);
    if as_channel_binary {
        command.arg("--ro-bind").arg(wefton).arg(CHANNEL_BIN);
    }
    command
        .arg("--clearenv")
        .arg("--setenv")
        .arg("PATH")
        .arg("/usr/bin:/bin")
        .arg("--setenv")
        .arg("HOME")
        .arg(&home)
        .arg("--setenv")
        .arg("WEFTON_CANARY_CONNECT")
        .arg("127.0.0.1:9")
        .arg("--")
        .arg(guest_exe)
        .arg("doctor")
        .arg("--data-dir")
        .arg(&data)
        .current_dir(root.path());
    (root, command)
}

#[test]
fn real_iso_d51_non_channel_binary_in_worker_space_runs_local_doctor() {
    let (_root, mut command) = sandbox(env!("CARGO_BIN_EXE_wefton"), false);
    let output = run_command_timeout(&mut command, Duration::from_secs(90)).unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains("worker_task_refused"),
        "non-channel binary was forced into the worker channel: {stderr}"
    );
    assert!(
        output.status.code().is_some(),
        "doctor did not exit normally: {stderr}"
    );
    let report: serde_json::Value = serde_json::from_str(
        stdout
            .lines()
            .rev()
            .find(|line| line.starts_with('{'))
            .expect("doctor printed no JSON report (channel refusal?)"),
    )
    .unwrap();
    assert!(
        report.get("rustToolchain").is_some(),
        "not a normal doctor answer: {report}"
    );
}

#[test]
fn real_iso_d51_channel_binary_also_runs_local_doctor() {
    // The role table allows doctor for every role, so the channel
    // binary runs it locally just like any other binary: the binary
    // path never decides. (This supersedes the earlier
    // channel-by-executable expectation for doctor.)
    let (_root, mut command) = sandbox(CHANNEL_BIN, true);
    let output = run_command_timeout(&mut command, Duration::from_secs(90)).unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains("worker_task_refused") && !stderr.contains("sandbox_role_refused"),
        "channel binary was refused instead of running doctor locally: {stderr}"
    );
    assert!(
        output.status.code().is_some(),
        "doctor did not exit normally: {stderr}"
    );
    let report: serde_json::Value = serde_json::from_str(
        stdout
            .lines()
            .rev()
            .find(|line| line.starts_with('{'))
            .expect("doctor printed no JSON report (channel refusal?)"),
    )
    .unwrap();
    assert!(
        report.get("rustToolchain").is_some(),
        "not a normal doctor answer: {report}"
    );
}
