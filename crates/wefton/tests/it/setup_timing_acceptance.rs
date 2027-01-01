//! ACCEPTANCE: setup phase timing (`WEFTON_SETUP_TIMING=1`).
//!
//! The installed setup command writes one `setup-phase-start <name>` /
//! `setup-phase <name> <elapsed> <ms>` line pair per phase to stderr when the
//! env var is set, and nothing when it is not. A stalled setup therefore
//! names the phase that never ended.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::Duration;

use super::harness::cli::run_installed_setup;
use super::harness::ext::run_command_timeout;

const RUNTIME: &[u8] = b"#!/bin/sh\necho 0.163.0\n";

fn data_root(root: &std::path::Path) {
    let sandbox = root.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    std::fs::write(
        sandbox.join("approved-roots.json"),
        serde_json::json!({"write":[root],"read_only":[]}).to_string(),
    )
    .unwrap();
    std::fs::write(sandbox.join("git-metadata.json"), br#"{"git":false}"#).unwrap();
    crate::harness::cli::seed_settled_sandbox_authorization(root);
    std::fs::write(
        root.join("sandbox.json"),
        serde_json::json!({
            "runtime":"bubblewrap", "executable":"/usr/bin/bwrap",
            "write":[root], "read_only":[]
        })
        .to_string(),
    )
    .unwrap();
    let runtime = root.join("runtime.exe");
    std::fs::write(&runtime, RUNTIME).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Plain setup invocation like the lnx_d07 tests, with explicit env control.
fn run_plain_setup(root: &std::path::Path, timing: bool) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.current_dir(root);
    command.args([
        "setup",
        "--actor",
        "human:test",
        "--runtime",
        "openai.codex",
    ]);
    command
        .arg("--data-dir")
        .arg(root)
        .arg("--runtime-binary")
        .arg(root.join("runtime.exe"));
    let home = tempfile::tempdir().expect("setup home");
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("HOME", home.path());
    if timing {
        command.env("WEFTON_SETUP_TIMING", "1");
    }
    for name in ["PATH", "TMP", "TEMP"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    run_command_timeout(&mut command, Duration::from_secs(120)).expect("setup finishes")
}

fn timing_lines(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.starts_with("setup-phase-start ") || line.starts_with("setup-phase "))
        .collect()
}

/// Parent phases in execution order, derived from `setup_real.rs` (args,
/// flow steps, platform check, results) and `platform_check/canary.rs`
/// (the canary run containing the walk and the probe). The second element
/// is the enclosing phase, if any.
const PHASES: &[(&str, Option<&str>)] = &[
    ("args", None),
    ("flow_data_dir", None),
    ("flow_sandbox", None),
    ("flow_signin", None),
    ("setup_host_probe", Some("flow_signin")),
    ("setup_first_use_plan", Some("flow_signin")),
    ("setup_first_use_fetch", Some("flow_signin")),
    ("setup_fetched_admission", Some("flow_signin")),
    ("setup_front_tail", Some("flow_signin")),
    ("flow_probe", None),
    ("flow_models", None),
    ("flow_project", None),
    ("platform_check", None),
    ("canary_run", Some("platform_check")),
    ("red_list_walk", Some("canary_run")),
    ("probe_spawn", Some("canary_run")),
    ("write_results", None),
];

/// Whether the flow called the step method. Only `not_run` (the `run_flow`
/// gates skipped the call) and `skipped: no_project` (the flag
/// short-circuits the call) prove it did not; every other detail —
/// including a skip decided inside the method such as
/// `skipped: not_git_repo` — means it ran and its lines must pair up.
fn flow_called(summary: &serde_json::Value, step: &str) -> bool {
    summary["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["step"] == step)
        .and_then(|entry| entry["detail"].as_str())
        .is_some_and(|detail| detail != "not_run" && detail != "skipped: no_project")
}

#[test]
fn flow_called_distinguishes_inside_skip_from_no_call() {
    let summary = |detail: &str| serde_json::json!({"steps": [{"step": "project", "ok": true, "detail": detail}]});
    assert!(!flow_called(&summary("not_run"), "project"));
    assert!(!flow_called(&summary("skipped: no_project"), "project"));
    assert!(flow_called(&summary("skipped: not_git_repo"), "project"));
    assert!(flow_called(&summary("failed: boom"), "project"));
    assert!(flow_called(&summary("already done"), "project"));
    assert!(!flow_called(&serde_json::json!({"steps": []}), "project"));
}

#[test]
fn setup_timing_lines_pair_up_in_order() {
    let root = tempfile::tempdir().unwrap();
    data_root(root.path());
    let output = run_plain_setup(root.path(), true);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let lines = timing_lines(&stderr);
    assert!(!lines.is_empty(), "timing enabled but no lines:\n{stderr}");
    assert_eq!(
        lines[0], "setup-phase-start args",
        "first line starts argument resolution:\n{stderr}"
    );
    let summary: serde_json::Value = stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())
        .expect("setup prints a JSON summary");
    // The probe phases exist only when setup found bwrap the same way the
    // product does.
    let bwrap = wefton_isolation_backends::sandbox_canary::find_bwrap(std::env::var_os("PATH"));
    let mut starts: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut ends: std::collections::BTreeMap<&str, (usize, u64, u64)> = Default::default();
    let mut details: std::collections::BTreeMap<&str, String> = Default::default();
    let unknown: std::collections::BTreeSet<_> = lines
        .iter()
        .filter_map(|line| {
            line.strip_prefix("setup-phase-start ")
                .or_else(|| line.strip_prefix("setup-phase "))
                .and_then(|rest| rest.split_whitespace().next())
        })
        .filter(|name| !PHASES.iter().any(|(known, _)| known == name))
        .collect();
    assert!(unknown.is_empty(), "unknown phases: {unknown:?}\n{stderr}");
    for (index, line) in lines.iter().enumerate() {
        if let Some(name) = line.strip_prefix("setup-phase-start ") {
            assert!(
                !name.contains([' ', '/', '\\']),
                "phase name carries no path: {line}"
            );
            assert!(
                starts.insert(name, index).is_none(),
                "phase starts twice: {line}\n{stderr}"
            );
        } else if let Some(rest) = line.strip_prefix("setup-phase ") {
            let mut parts = rest.split(' ');
            let name = parts.next().unwrap_or_default();
            let elapsed: u64 = parts
                .next()
                .unwrap_or_default()
                .parse()
                .unwrap_or_else(|_| panic!("elapsed must be numeric: {line}"));
            let phase_ms: u64 = parts
                .next()
                .unwrap_or_default()
                .parse()
                .unwrap_or_else(|_| panic!("phase ms must be numeric: {line}"));
            assert!(
                phase_ms <= elapsed,
                "phase fits inside elapsed: {line}\n{stderr}"
            );
            if let Some(detail) = parts.next() {
                details.insert(name, detail.to_owned());
            }
            assert!(
                ends.insert(name, (index, elapsed, phase_ms)).is_none(),
                "phase ends twice: {line}\n{stderr}"
            );
        }
    }
    for (name, parent) in PHASES {
        let required = match *name {
            "red_list_walk" | "probe_spawn" => bwrap.is_some(),
            "setup_host_probe" | "setup_front_tail" => flow_called(&summary, "signin"),
            "setup_first_use_plan" | "setup_first_use_fetch" | "setup_fetched_admission" => false,
            flow if flow.starts_with("flow_") => flow_called(&summary, &flow["flow_".len()..]),
            _ => true,
        };
        match (required, starts.get(name), ends.get(name)) {
            (_, Some(_), Some(_)) => {}
            (false, None, None) => {}
            _ => panic!(
                "phase {name} required={required} but starts={} ends={}:\n{stderr}",
                starts.contains_key(name),
                ends.contains_key(name)
            ),
        }
        if let (Some(start), Some((end, _, _)), Some(mother)) =
            (starts.get(name), ends.get(name), parent)
        {
            let mother_start = starts
                .get(mother)
                .unwrap_or_else(|| panic!("parent {mother} missing:\n{stderr}"));
            let (mother_end, _, _) = ends
                .get(mother)
                .unwrap_or_else(|| panic!("parent {mother} missing:\n{stderr}"));
            assert!(
                *mother_start < *start && *start < *end && *end < *mother_end,
                "nested phase {name} escapes {mother}:\n{stderr}"
            );
        }
    }
    // Sequential top-level phases start and end in code order; nested
    // phases are already pinned inside their parents above.
    let mut last_start = 0usize;
    let mut last_end = 0usize;
    for (name, parent) in PHASES {
        if parent.is_some() {
            continue;
        }
        if let Some(start) = starts.get(name) {
            assert!(
                *start >= last_start,
                "starts out of order at {name}:\n{stderr}"
            );
            last_start = *start;
        }
        if let Some((end, _, _)) = ends.get(name) {
            assert!(*end >= last_end, "ends out of order at {name}:\n{stderr}");
            last_end = *end;
        }
    }
    if starts.contains_key("red_list_walk") {
        assert_eq!(
            details
                .get("red_list_walk")
                .map(|detail| detail.starts_with("masks=")),
            Some(true),
            "walk reports a mask count when it runs:\n{stderr}"
        );
    }
}

#[test]
fn setup_timing_lines_absent_without_env() {
    let root = tempfile::tempdir().unwrap();
    data_root(root.path());
    let output = run_plain_setup(root.path(), false);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        timing_lines(&stderr).is_empty(),
        "no timing without the env var:\n{stderr}"
    );
}

#[test]
fn run_installed_setup_enables_timing() {
    let root = tempfile::tempdir().unwrap();
    data_root(root.path());
    let mut command = crate::harness::ext::wefton_command();
    command.current_dir(root.path());
    command.args([
        "setup",
        "--actor",
        "human:test",
        "--runtime",
        "openai.codex",
    ]);
    command
        .arg("--data-dir")
        .arg(root.path())
        .arg("--runtime-binary")
        .arg(root.path().join("runtime.exe"));
    let output = run_installed_setup(&mut command, Duration::from_secs(120));
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        timing_lines(&stderr)
            .first()
            .is_some_and(|first| *first == "setup-phase-start args"),
        "harness enables timing:\n{stderr}"
    );
}

#[test]
fn slow_child_partial_stderr_reaches_timeout_text() {
    // More than the 4 KB tail, then the marker, so the tail is exactly the
    // last 4 KB and still contains the marker.
    let mut command = Command::new("sh");
    command.args([
        "-c",
        r"head -c 8192 /dev/zero | tr '\0' 'A' >&2; echo SLOW-PARTIAL-7f3a >&2; sleep 30",
    ]);
    let error = match run_command_timeout(&mut command, Duration::from_secs(2)) {
        Err(error) => error,
        Ok(_) => panic!("slow child must time out"),
    };
    let text = error.to_string();
    assert!(text.contains("timed out after"), "{text}");
    assert!(
        text.contains("SLOW-PARTIAL-7f3a"),
        "partial stderr reaches the timeout text (tail {} bytes): {text}",
        error.stderr_tail.len()
    );
    let mut expected = vec![b'A'; 4096 - "SLOW-PARTIAL-7f3a\n".len()];
    expected.extend_from_slice(b"SLOW-PARTIAL-7f3a\n");
    assert_eq!(error.stderr_tail, expected, "tail is the last 4 KB");
}

#[test]
fn detached_descendant_holds_pipe_but_tail_survives() {
    // The setsid grandchild survives the process-group kill holding stderr
    // open, so EOF never arrives; the timeout must still report the marker
    // the child wrote before the kill, and the test must end on time.
    struct Release(tempfile::TempDir);
    impl Drop for Release {
        fn drop(&mut self) {
            let _ = std::fs::write(self.0.path().join("release"), b"release");
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            while !self.0.path().join("done").exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let release = Release(tempfile::tempdir().unwrap());
    let start = std::time::Instant::now();
    let mut command = Command::new("sh");
    command.env("WF_HOLD_DIR", release.0.path());
    command.args([
        "-c",
        "echo DETACHED-MARKER-4d2c >&2; setsid sh -c 'n=0; while [ ! -f \"$WF_HOLD_DIR/release\" ] && [ \"$n\" -lt 6000 ]; do sleep 0.1; n=$((n + 1)); done; : > \"$WF_HOLD_DIR/done\"' >&2 2>&1 <&- & sleep 3600",
    ]);
    let error = match run_command_timeout(&mut command, Duration::from_secs(2)) {
        Err(error) => error,
        Ok(_) => panic!("child must time out"),
    };
    drop(release);
    let wall = start.elapsed();
    assert!(
        wall < Duration::from_secs(60),
        "test ends within its bound: {wall:?}"
    );
    let text = error.to_string();
    assert!(
        text.contains("DETACHED-MARKER-4d2c"),
        "tail reports what was written before the kill: {text}"
    );
}
