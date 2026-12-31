use std::fs::{OpenOptions, TryLockError};
use std::path::Path;
use std::process::Output;

const LOCK: &str = ".wefton-windows-session.lock";

fn installed(root: &Path, args: &[&str]) -> Output {
    let bin = std::env::var_os("WINLIFT_GATE_RELEASE")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into());
    crate::harness::ext::wefton_command_from(bin)
        .args(args)
        .arg("--data-dir")
        .arg(root)
        .output()
        .expect("execute installed command")
}

fn refused(output: Output, expected: &str) {
    assert!(!output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(text.contains(expected), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
}

#[test]
fn unsupported_paths() {
    let root = tempfile::tempdir().unwrap();
    for (args, expected) in [
        (
            &["session", "stop", "--agent", "a"][..],
            "standalone one-turn",
        ),
        (
            &["session", "run", "--agent", "a"],
            "windows_session_once_required",
        ),
        (
            &["session", "run", "--agent", "a", "--once", "--max-hops=2"],
            "windows_session_polling_unsupported",
        ),
        (
            &["session", "run", "--agent", "a", "--once", "--poll-ms=10"],
            "windows_session_polling_unsupported",
        ),
    ] {
        refused(installed(root.path(), args), expected);
        assert!(!root.path().join(LOCK).exists());
    }
}

#[test]
fn same_scope_lock() {
    let root = tempfile::tempdir().unwrap();
    let file = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(root.path().join(LOCK))
        .unwrap();
    file.try_lock().unwrap();
    let args = ["session", "run", "--agent", "a", "--once", "--write"];
    refused(
        installed(root.path(), &args),
        "windows_session_scope_locked",
    );
    assert!(matches!(
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.path().join(LOCK))
            .unwrap()
            .try_lock(),
        Err(TryLockError::WouldBlock)
    ));
    drop(file);
    let after = installed(root.path(), &args);
    assert!(!after.status.success(), "{after:?}");
    assert!(
        !String::from_utf8_lossy(&after.stderr).contains("windows_session_scope_locked"),
        "{after:?}"
    );
}
