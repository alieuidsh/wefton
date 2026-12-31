use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::ProcessSpawnRequest;
use wefton_execution_ports::runner_host::{RunnerHostPort, RunnerLaunchSnapshot};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_process::native_runner_host;

fn path(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}
fn profile() -> RunnerLaunchSnapshot {
    RunnerLaunchSnapshot {
        executable: path("X"),
        cwd: path("W"),
        environment: BTreeMap::from([("E".into(), "value".into())]),
        data_root: path("R"),
        project_id: "p".into(),
        actor: "human:test".into(),
        interval: Duration::from_secs(10),
        paused: false,
    }
}
fn err(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}
fn profile_error() -> WeftonError {
    err(
        ErrorCode::InvalidInput,
        "Invalid runner launch profile",
        "runner_profile_invalid",
    )
}

#[test]
fn runner_request_shape() {
    let host = native_runner_host(None).unwrap();
    for value in ["", "a\0b", "a\rb", "a\nb"] {
        assert_eq!(
            host.daemon_spawn_request(value).unwrap_err(),
            err(
                ErrorCode::InvalidInput,
                "Invalid runner host input",
                "runner_host_input_invalid"
            )
        );
    }
}

#[test]
fn runner_snapshot_shape() {
    for value in ["", "a\0b", "a\rb", "a\nb"] {
        let mut p = profile();
        p.project_id = value.into();
        assert_eq!(native_runner_host(Some(&p)).err().unwrap(), profile_error());
        let mut p = profile();
        p.actor = value.into();
        assert_eq!(native_runner_host(Some(&p)).err().unwrap(), profile_error());
    }
    let mut p = profile();
    p.actor = "human:test\n".into();
    assert_eq!(native_runner_host(Some(&p)).err().unwrap(), profile_error());
    for field in 0..3 {
        for value in [PathBuf::new(), PathBuf::from("relative")] {
            let mut p = profile();
            match field {
                0 => p.executable = value,
                1 => p.cwd = value,
                _ => p.data_root = value,
            }
            assert_eq!(native_runner_host(Some(&p)).err().unwrap(), profile_error());
        }
    }
    #[cfg(unix)]
    for field in 0..3 {
        use std::os::unix::ffi::OsStringExt;
        let mut p = profile();
        let value = path("invalid").join(std::ffi::OsString::from_vec(vec![0xff]));
        match field {
            0 => p.executable = value,
            1 => p.cwd = value,
            _ => p.data_root = value,
        }
        assert_eq!(native_runner_host(Some(&p)).err().unwrap(), profile_error());
    }
    let mut p = profile();
    p.interval = Duration::ZERO;
    assert_eq!(native_runner_host(Some(&p)).err().unwrap(), profile_error());
}

#[test]
fn runner_profile_missing() {
    let missing = err(
        ErrorCode::NotFound,
        "Runner launch profile unavailable",
        "runner_profile_missing",
    );
    assert_eq!(
        native_runner_host(None)
            .unwrap()
            .daemon_spawn_request("p")
            .unwrap_err(),
        missing
    );
    assert_eq!(
        native_runner_host(Some(&profile()))
            .unwrap()
            .daemon_spawn_request("other")
            .unwrap_err(),
        missing
    );
}

#[test]
fn runner_request_and_interleaved_profiles() {
    let p = profile();
    let host = native_runner_host(Some(&p)).unwrap();
    let mut q = profile();
    q.project_id = "q".into();
    q.actor = "actor:q".into();
    q.paused = true;
    q.interval = Duration::from_millis(1250);
    q.environment.insert("Q".into(), "different".into());
    let other = native_runner_host(Some(&q)).unwrap();
    let first = host.daemon_spawn_request("p").unwrap();
    let expected = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls {
            stdio_null: true,
            ..Default::default()
        },
        command: p.executable.to_str().unwrap().into(),
        argv: vec![
            "runner".into(),
            "start".into(),
            "--no-restart".into(),
            "--daemon".into(),
            "--project".into(),
            "p".into(),
            "--actor".into(),
            "human:test".into(),
            "--interval".into(),
            "10".into(),
            "--data-dir".into(),
            p.data_root.to_str().unwrap().into(),
        ],
        cwd: p.cwd.clone(),
        environment: p.environment.clone(),
        deadline: PlatformDeadline {
            operation_id: first.deadline.operation_id.clone(),
            phase: "spawn".into(),
            remaining_ms: 30000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    assert!(!first.deadline.operation_id.is_empty());
    assert_eq!(first, expected);
    assert!(!first.controls.is_none());
    let second = other.daemon_spawn_request("q").unwrap();
    assert_eq!(second.argv.iter().filter(|v| *v == "--paused").count(), 1);
    assert_eq!(second.argv[9], "1.25");
    assert_eq!(second.environment, q.environment);
    let again = host.daemon_spawn_request("p").unwrap();
    assert_eq!(again.argv, first.argv);
    assert_eq!(again.cwd, first.cwd);
    assert_eq!(again.environment, first.environment);
    assert_eq!(host.self_pid().unwrap(), std::process::id());
}

#[test]
fn runner_bound_profile_is_owned() {
    let mut snapshot = profile();
    let host = native_runner_host(Some(&snapshot)).unwrap();
    let before = host.daemon_spawn_request("p").unwrap();
    snapshot.executable = path("other-executable");
    snapshot.cwd = path("other-cwd");
    snapshot.data_root = path("other-root");
    snapshot.actor = "other-actor".into();
    snapshot.interval = Duration::from_millis(1250);
    snapshot.paused = true;
    snapshot.environment.insert("E".into(), "changed".into());
    let mut after = host.daemon_spawn_request("p").unwrap();
    assert_ne!(before.deadline.operation_id, after.deadline.operation_id);
    after
        .deadline
        .operation_id
        .clone_from(&before.deadline.operation_id);
    assert_eq!(before, after);
}
