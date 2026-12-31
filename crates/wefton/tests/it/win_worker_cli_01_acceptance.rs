//! ACCEPTANCE:

#![cfg(windows)]

//! A host-side caller that starts the helper directly, forging scope agent
//! and role on its command line: refused, before anything is touched. Bound
//! or not, no caller outside the channel server holds a live nonce.

#[test]
fn direct_host_helper_invocation_is_refused() {
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .arg(wefton::worker_cli_wire::HOST_FLAG)
        .arg(dir.path())
        .args(["proj-a", "agent1", "worker"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove(wefton::worker_cli_wire::CALLBACK_ENV);
    for key in wefton_cli::caller::BINDING_KEYS {
        command.env_remove(key);
    }
    let out = command.output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("worker_task_refused"), "{text}");
}
