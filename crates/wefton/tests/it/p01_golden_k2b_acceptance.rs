//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::collections::BTreeSet;
use std::time::Duration;

use crate::harness;

#[test]
fn installed_registry_keeps_production_groups_and_omits_removed_serve() {
    let root = tempfile::Builder::new()
        .prefix("wefton p01 golden k2b ")
        .tempdir()
        .unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.path().join("home"))
        .env("WEFTON_DATA_DIR", &data)
        .env("TZ", "UTC")
        .env("LANG", "C")
        .current_dir(root.path())
        .arg("help");
    let output = harness::ext::run_command_timeout(&mut command, Duration::from_secs(35))
        .unwrap_or_else(|error| panic!("run the installed wefton binary: {error:?}"));
    assert!(
        output.status.success(),
        "wefton help failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The unknown-command refusal no longer dumps the registry; the group
    // list lives in the help text, one usage line per command.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let groups: BTreeSet<&str> = stdout
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|word| !word.is_empty())
        .collect();
    assert!(!groups.is_empty(), "no subcommands listed: {stdout}");
    for expected in ["version", "backup", "batch", "status", "message"] {
        assert!(
            groups.contains(expected),
            "installed registry lacks {expected}: {stdout}"
        );
    }
    assert!(
        !groups.contains("serve"),
        "removed serve still listed: {stdout}"
    );
}

#[test]
fn installed_binary_reports_version_json() {
    let root = tempfile::Builder::new()
        .prefix("wefton p01 golden k2b ")
        .tempdir()
        .unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.path().join("home"))
        .env("WEFTON_DATA_DIR", &data)
        .env("TZ", "UTC")
        .env("LANG", "C")
        .current_dir(root.path())
        .arg("version")
        .arg("--json");
    let output = harness::ext::run_command_timeout(&mut command, Duration::from_secs(35))
        .unwrap_or_else(|error| panic!("run the installed wefton binary: {error:?}"));
    assert!(
        output.status.success(),
        "wefton version --json failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("version --json prints JSON");
    assert_eq!(
        value.get("version").and_then(serde_json::Value::as_str),
        Some(env!("CARGO_PKG_VERSION"))
    );
}
