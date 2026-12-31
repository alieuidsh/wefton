use std::time::Duration;
use wefton_execution_ports::runner_host::{
    RunnerHostPort, RunnerLaunchSnapshot, RunnerTerminationPolicy,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

#[test]
#[rustfmt::skip]
fn runner_host_stubs_are_reachable() {
    let snapshot = RunnerLaunchSnapshot {
        executable: std::env::temp_dir().join("wefton-runner-host-test-executable"),
        cwd: std::env::temp_dir().join("wefton-runner-host-test-cwd"),
        environment: Default::default(),
        data_root: std::env::temp_dir().join("wefton-runner-host-test-data"),
        project_id: "project".into(),
        actor: "actor".into(),
        interval: Duration::from_secs(10),
        paused: false,
    };
    let host: wefton_process::NativeRunnerHost =
        match wefton_process::native_runner_host(Some(&snapshot)) {
            Ok(host) => host,
            Err(error) => panic!("unexpected construction error: {error:?}"),
        };
    let mut invalid = snapshot.clone();
    invalid.interval = Duration::ZERO;
    let error = match wefton_process::native_runner_host(Some(&invalid)) {
        Ok(_) => panic!("zero interval must be rejected"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "Invalid runner launch profile");
    assert_eq!(
        error.details,
        [(
            "reason".to_string(),
            JsonValue::String("runner_profile_invalid".to_string())
        )]
        .into()
    );
    let no_profile_host = match wefton_process::native_runner_host(None) {
        Ok(host) => host,
        Err(error) => panic!("unexpected construction error: {error:?}"),
    };
    for (index, host) in [host, no_profile_host].into_iter().enumerate() {
        if index == 0 {
            let request = host.daemon_spawn_request("project").unwrap();
            let expected = wefton_execution_ports::process::ProcessSpawnRequest {
                controls: wefton_execution_ports::process::SpawnControls { stdio_null: true, ..Default::default() },
                command: snapshot.executable.to_str().unwrap().to_string(),
                argv: vec!["runner".into(), "start".into(), "--no-restart".into(), "--daemon".into(), "--project".into(), "project".into(), "--actor".into(), "actor".into(), "--interval".into(), "10".into(), "--data-dir".into(), snapshot.data_root.to_str().unwrap().into()],
                cwd: snapshot.cwd.clone(),
                environment: snapshot.environment.clone(),
                deadline: wefton_contracts::platform_records::PlatformDeadline {
                    operation_id: request.deadline.operation_id.clone(),
                    phase: "spawn".into(),
                    remaining_ms: 30_000,
                    absolute_not_after_utc: None,
                    clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
                },
            };
            assert!(!request.deadline.operation_id.is_empty());
            assert_eq!(request, expected);
        } else {
            let error = host.daemon_spawn_request("project").unwrap_err();
            assert_eq!(error.code, ErrorCode::NotFound);
            assert_eq!(error.message, "Runner launch profile unavailable");
            assert_eq!(error.details, [("reason".to_string(), JsonValue::String("runner_profile_missing".to_string()))].into());
        }
        let self_pid = std::process::id();
        assert_eq!(host.self_pid().unwrap(), self_pid);
        assert!(host.process_start_identity(self_pid, Duration::from_secs(1)).unwrap().is_some());
        assert_eq!(host.terminate_tree(self_pid, None, RunnerTerminationPolicy::RequireConfirmed, Duration::from_secs(1)), Ok(wefton_execution_ports::runner_host::RunnerTerminationOutcome::IdentityUnconfirmed));
    }
}
