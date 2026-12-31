//! A process that stays alive while its program file is replaced, then
//! launches a sandbox.
#![cfg(target_os = "linux")]

use std::io::{BufRead as _, Write as _};
use std::process::{Command, Stdio};
use std::time::Duration;
use wefton_isolation_backends::linux_exec::HostMask;
use wefton_isolation_backends::sandbox_canary::{Outcome, ProbeRequest, find_bwrap, run};

const ROLE: &str = "WEFTON_REPLACED_PROGRAM_TEST";
const NAME: &str = "replaced_program::real_iso_replaced_program_asks_for_a_restart";

/// Runs inside the copied program: wait until it is replaced, then launch.
fn long_running(dir: &std::path::Path) {
    let mut go = String::new();
    std::io::stdin().lock().read_line(&mut go).unwrap();
    let workspace = dir.join("space");
    std::fs::create_dir(&workspace).unwrap();
    let secret = dir.join("secret");
    std::fs::create_dir(&secret).unwrap();
    let outcome = run(&ProbeRequest {
        bwrap: &find_bwrap(std::env::var_os("PATH")).expect("bwrap"),
        workspace: &workspace,
        masks: &[HostMask {
            path: secret,
            directory: true,
            from: None,
        }],
        connect: "127.0.0.1:9",
        deadline: Duration::from_secs(4),
        data_dir: dir,
    });
    match outcome {
        Outcome::LaunchFailed { detail, .. } => {
            assert!(detail.contains("restart this process"), "{detail}");
        }
        other => panic!("expected the restart refusal, got {other:?}"),
    }
}

#[test]
fn real_iso_replaced_program_asks_for_a_restart() {
    if let Some(dir) = std::env::var_os(ROLE) {
        long_running(std::path::Path::new(&dir));
        return;
    }
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let program = root.path().join("program");
    std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let mut command = Command::new(&program);
    command
        .args(["--exact", NAME])
        .env(ROLE, root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Another test's fork can briefly hold the copy open for writing.
    let mut child = loop {
        match command.spawn() {
            Ok(child) => break child,
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("{error}"),
        }
    };
    // The installer removes the old file and writes a new one.
    std::fs::remove_file(&program).unwrap();
    std::fs::write(&program, b"new release").unwrap();
    child.stdin.take().unwrap().write_all(b"go\n").unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
