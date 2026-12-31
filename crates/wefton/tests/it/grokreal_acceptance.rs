//! Real CLI entry tests for the fixes.

use crate::harness::ext::wefton_command;

#[test]
fn setup_unknown_option_names_use_defaults() {
    let dir = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let output = wefton_command()
        .env("HOME", dir.path())
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .args(["setup", "--use-defaults", "--data-dir"])
        .arg(dir.path().join("data"))
        .output()
        .expect("run wefton setup --use-defaults");
    assert!(!output.status.success(), "{output:?}");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        combined.contains("unknown setup option: --use-defaults"),
        "expected offending option name, got: {combined}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_surfaces_last_early_exit_for_ready_grok() {
    let dir = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let data = dir.path().join("data");
    let runtimes = data.join("runtimes");
    let logs = data.join("logs");
    std::fs::create_dir_all(&runtimes).unwrap();
    std::fs::create_dir_all(&logs).unwrap();

    let stub = dir.path().join("grok-stub");
    wefton_testkit::exec_fixture::write_executable(&stub, b"#!/bin/sh\nexit 0\n", 0o755).unwrap();
    let registry = serde_json::json!({
        "version": 1,
        "runtimes": [{
            "id": "xai.grok",
            "state": "READY",
            "path": stub.display().to_string(),
            "pluginVersion": "2.0.21",
        }]
    });
    std::fs::write(runtimes.join("registry.json"), registry.to_string()).unwrap();

    let early = serde_json::json!({
        "runtime": "xai.grok",
        "method": "initialize",
        "exitCode": 1,
        "signal": null,
        "stderrTail": "grok: set aside the stale runtime: Resource busy (os error 16)",
        "atUnix": 1700000000
    });
    std::fs::write(logs.join("early-exit-xai.grok.json"), early.to_string()).unwrap();

    let output = wefton_command()
        .env("HOME", dir.path())
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .args(["doctor", "--no-canary", "--json", "--data-dir"])
        .arg(&data)
        .output()
        .expect("run wefton doctor");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|err| {
        panic!(
            "invalid doctor json ({err}): stdout={stdout} stderr={}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    let entry = report["turn"]["registered"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["runtime"] == "xai.grok"))
        .unwrap_or_else(|| panic!("missing xai.grok row in doctor report: {report}"));
    assert_eq!(entry["lastEarlyExit"]["exitCode"], 1, "{entry}");
    assert!(
        entry["lastEarlyExit"]["stderrTail"]
            .as_str()
            .is_some_and(|s| s.contains("Resource busy")),
        "{entry}"
    );
    assert!(
        !stdout.contains("Install the grok CLI"),
        "registered Grok should not suggest installing grok CLI: {stdout}"
    );
}
