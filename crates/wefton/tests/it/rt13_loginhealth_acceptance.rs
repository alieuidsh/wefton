//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::path::Path;
use std::time::Duration;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::{
    compose::ExecutionInputs,
    process::{ProcessSpawnRequest, SpawnControls},
};
use wefton_sign_in::login_health::{CliProbe, LoginProbe, PortCliProbe, ProbeOutcome};

fn probe_in<'a>(execution: &'a ExecutionInputs, cli: &'a CliProbe, cwd: &Path) -> PortCliProbe<'a> {
    PortCliProbe {
        cli,
        process: execution.process.as_ref(),
        clock: execution.clock.as_ref(),
        request: ProcessSpawnRequest {
            command: String::new(),
            argv: Vec::new(),
            cwd: cwd.to_path_buf(),
            environment: execution.child_environment.clone(),
            controls: SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: "login-health-test".into(),
                phase: "cleanup".into(),
                remaining_ms: 5000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        },
        presence: wefton_sign_in::login_health::LoginPresence::default(),
    }
}

#[test]
fn classifier_recognizes_revoked_and_reused_logins() {
    let production = harness::Prod::new();
    let dir = tempfile::tempdir().unwrap();
    let script = std::path::absolute(dir.path().join("login-health-cli")).unwrap();
    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\n/bin/cat response\nexit 1\n",
        0o700,
    )
    .unwrap();
    let cli = CliProbe {
        codex: script.clone(),
        muse: script.clone(),
        grok: script,
        timeout: Duration::from_secs(3),
    };
    let probe = probe_in(production.execution_inputs(), &cli, dir.path());
    for (runtime, text, expected) in [
        ("openai.codex", "HTTP 401", ProbeOutcome::Revoked),
        (
            "openai.codex",
            "refresh_token_reused",
            ProbeOutcome::RefreshReused,
        ),
        ("muse", "not logged in", ProbeOutcome::NotLoggedIn),
        (
            "grok",
            "unrecognized",
            ProbeOutcome::Unknown("unrecognized response".into()),
        ),
    ] {
        std::fs::write(dir.path().join("response"), text).unwrap();
        assert_eq!(probe.probe(runtime), expected);
    }
}

#[test]
fn pending_reader_is_unknown_without_launching_a_cli() {
    let production = harness::Prod::new();
    let dir = tempfile::tempdir().unwrap();
    let script = std::path::absolute(dir.path().join("login-health-cli")).unwrap();
    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\nprintf started > launched\n",
        0o700,
    )
    .unwrap();
    let cli = CliProbe {
        codex: script.clone(),
        muse: script.clone(),
        grok: script,
        timeout: Duration::from_secs(3),
    };
    let probe = probe_in(production.execution_inputs(), &cli, dir.path());
    // Canonical ids, declared legacy aliases, and suffix ids that must
    // never match (and never spawn) — all zero-spawn.
    for runtime in [
        "github.copilot",
        "copilot",
        "google.agy",
        "agy",
        "unverified.copilot",
        "unverified.codex",
        "unverified.grok",
    ] {
        assert!(
            matches!(probe.probe(runtime), ProbeOutcome::Unknown(_)),
            "{runtime} must be Unknown without spawning"
        );
    }
    assert!(!dir.path().join("launched").exists());
}

#[test]
fn native_process_timeout_reaps_the_cli() {
    let production = harness::Prod::new();
    let directory = tempfile::tempdir().unwrap();
    let script = std::path::absolute(directory.path().join("login-health-cli")).unwrap();
    let pid_path = directory.path().join("pid");
    let body = format!(
        "#!/bin/sh\nprintf '%s' \"$$\" > '{}'\nexec sleep 3600\n",
        pid_path.display()
    );
    wefton_testkit::exec_fixture::write_executable(&script, body.as_bytes(), 0o700).unwrap();
    let execution = production.execution_inputs();
    let cli = CliProbe {
        codex: script.clone(),
        muse: script.clone(),
        grok: script.clone(),
        timeout: Duration::from_secs(1),
    };
    let probe = probe_in(execution, &cli, directory.path());
    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\n[ \"$1\" = app-server ] || exit 2\ninput=$(/bin/cat)\ncase \"$input\" in *initialize*account/read*) printf '%s\\n' '{\"id\":2,\"result\":{\"account\":{}}}' ;; *) exit 3 ;; esac\n",
        0o700,
    )
    .unwrap();
    assert_eq!(probe.probe("codex"), ProbeOutcome::Ok);
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s' \"$$\" > '{}'\nexec sleep 3600\n",
            pid_path.display()
        ),
    )
    .unwrap();
    assert_eq!(probe.probe("grok"), ProbeOutcome::Unknown("timeout".into()));
    let pid: u32 = std::fs::read_to_string(pid_path).unwrap().parse().unwrap();
    assert!(!execution.probe.is_pid_alive(pid).unwrap());
}
