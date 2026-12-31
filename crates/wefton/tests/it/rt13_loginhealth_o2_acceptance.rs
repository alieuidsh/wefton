//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::time::Duration;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_sign_in::login_health::{CliProbe, LoginProbe, PortCliProbe, ProbeOutcome};

#[test]
fn native_codex_probe_classifies_revoked_login() {
    let production = harness::Prod::new();
    let dir = tempfile::tempdir().unwrap();
    let script = std::path::absolute(dir.path().join("login-health-cli")).unwrap();
    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\n[ \"$1\" = app-server ] || exit 2\nprintf '%s\\n' 'HTTP 401' >&2\nexit 1\n",
        0o700,
    )
    .unwrap();

    let execution = production.execution_inputs();
    let cli = CliProbe {
        codex: script.clone(),
        muse: script.clone(),
        grok: script,
        timeout: Duration::from_secs(3),
    };
    let probe = PortCliProbe {
        cli: &cli,
        process: execution.process.as_ref(),
        clock: execution.clock.as_ref(),
        request: ProcessSpawnRequest {
            command: String::new(),
            argv: Vec::new(),
            cwd: dir.path().to_owned(),
            environment: Default::default(),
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
    };
    assert_eq!(probe.probe("openai.codex"), ProbeOutcome::Revoked);
}
