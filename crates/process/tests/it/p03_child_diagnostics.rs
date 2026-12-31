//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::process::{Command, Stdio};

const DUMMY_ARG: &str = "p03-synthetic-private-argument";

#[test]
fn secret_probe() {
    let fixture = wefton_process::test_guard::ChildGuard::spawn(
        Command::new("/bin/sh")
            .args(["-c", "read -r line", "fixture", DUMMY_ARG])
            .stdin(Stdio::piped()),
    )
    .unwrap();
    let pid = fixture.id();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/p0-children.sh");
    let output = Command::new(script).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains(DUMMY_ARG),
        "leftover script exposed a fixture argument"
    );
    let expected = format!("leftover pid {pid}");
    assert!(stdout.lines().any(|line| line == expected));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(DUMMY_ARG));
}
