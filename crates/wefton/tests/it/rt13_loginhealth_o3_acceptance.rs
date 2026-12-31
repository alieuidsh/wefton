//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::os::unix::fs::PermissionsExt;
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
fn o3_native_probe_drives_production_entry() {
    let production = harness::Prod::new();
    let dir = tempfile::tempdir().unwrap();
    let script = std::path::absolute(dir.path().join("login-health-cli")).unwrap();
    std::fs::write(
        &script,
        "#!/bin/sh\n/bin/cat response\nexit \"$(/bin/cat status)\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let cli = CliProbe {
        codex: script.clone(),
        muse: script.clone(),
        grok: script,
        timeout: Duration::from_secs(3),
    };
    let probe = probe_in(production.execution_inputs(), &cli, dir.path());
    std::fs::write(dir.path().join("response"), "HTTP 401").unwrap();
    std::fs::write(dir.path().join("status"), "1").unwrap();
    assert_eq!(probe.probe("openai.codex"), ProbeOutcome::Revoked);
    std::fs::write(dir.path().join("response"), "{\"status\":\"ok\"}").unwrap();
    std::fs::write(dir.path().join("status"), "0").unwrap();
    assert_eq!(probe.probe("grok"), ProbeOutcome::Ok);
}
