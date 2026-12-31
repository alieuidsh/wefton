//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::Prod;

#[test]
fn unknown_command_with_or_without_help_is_usage_error() {
    let h = Prod::new();
    for name in ["api-keys", "keys"] {
        for extra in [&[][..], &["--help"][..]] {
            let mut args = vec![name];
            args.extend_from_slice(extra);
            let out = h.run_cli(&args);
            assert_eq!(
                out.status.code(),
                Some(2),
                "{args:?} must exit 2, stdout: {}",
                out.stdout_str()
            );
            assert!(
                out.stderr_str().contains("unknown command"),
                "{args:?} stderr must say unknown command: {}",
                out.stderr_str()
            );
            assert!(
                out.stderr_str().contains(name),
                "{args:?} stderr must name {name}: {}",
                out.stderr_str()
            );
        }
    }
}

#[test]
fn unknown_command_with_flag_first_help_is_usage_error() {
    let h = Prod::new();
    for name in ["api-keys", "keys"] {
        let out = h.run_cli(&["--help", name]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "--help {name} must exit 2, stdout: {}",
            out.stdout_str()
        );
        assert!(
            out.stderr_str().contains("unknown command"),
            "--help {name} stderr must say unknown command: {}",
            out.stderr_str()
        );
        assert!(
            out.stderr_str().contains(name),
            "--help {name} stderr must name {name}: {}",
            out.stderr_str()
        );
    }
    let out = h.run_cli(&["help", "api-keys"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "help api-keys must exit 2, stdout: {}",
        out.stdout_str()
    );
    assert!(
        out.stderr_str().contains("unknown command"),
        "help api-keys stderr must say unknown command: {}",
        out.stderr_str()
    );
}

#[test]
fn known_command_help_still_prints_usage() {
    let h = Prod::new();
    let out = h.run_cli(&["status", "--help"]);
    assert!(
        out.status.success(),
        "status --help must exit 0, stderr: {}",
        out.stderr_str()
    );
    assert!(
        out.stdout_str().contains("status"),
        "status --help must print status usage: {}",
        out.stdout_str()
    );
    let out = h.run_cli(&["--help", "status"]);
    assert!(
        out.status.success(),
        "--help status must exit 0, stderr: {}",
        out.stderr_str()
    );
    assert!(
        out.stdout_str().contains("Usage: wefton"),
        "--help status must print usage: {}",
        out.stdout_str()
    );
    assert!(
        out.stdout_str().contains("status [--json"),
        "--help status must print status help, not the full list: {}",
        out.stdout_str()
    );
    assert!(
        !out.stdout_str().contains("batch [-] [--file"),
        "--help status must not print the full usage list: {}",
        out.stdout_str()
    );
}
