use std::time::Duration;
use wefton_execution_ports::runner_host::{RunnerHostPort, RunnerTerminationPolicy};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Invalid runner host input".into(),
        details: [(
            "reason".into(),
            JsonValue::String("runner_host_input_invalid".into()),
        )]
        .into(),
    }
}

#[test]
fn runner_request_shape() {
    let host = wefton_process::native_runner_host(None).unwrap();
    for (pid, timeout) in [
        (0, Duration::from_secs(1)),
        (1, Duration::ZERO),
        (1, Duration::MAX),
    ] {
        assert_eq!(host.process_start_identity(pid, timeout), Err(invalid()));
        assert_eq!(
            host.terminate_tree(
                pid,
                None,
                RunnerTerminationPolicy::RequireConfirmed,
                timeout
            ),
            Err(invalid())
        );
    }
}

#[test]
fn runner_self_pid() {
    let host = wefton_process::native_runner_host(None).unwrap();
    assert_eq!(host.self_pid(), Ok(std::process::id()));
}

#[cfg(target_os = "linux")]
#[test]
fn crprocess_03_escalate() {
    use std::io::BufRead;
    use std::time::Instant;
    use wefton_execution_ports::process::ProcessPort;
    use wefton_execution_ports::runner_host::RunnerTerminationOutcome;
    use wefton_process::test_guard::ChildGuard;

    struct Rescue(u32);
    impl Drop for Rescue {
        fn drop(&mut self) {
            let port = wefton_process::tree_supervision::native_tree_supervisor(false);
            let _ = port.signal_process(
                &wefton_execution_ports::process::SignalTarget::UnrecordedByForce { pid: self.0 },
                true,
            );
        }
    }

    let host = wefton_process::native_runner_host(None).unwrap();
    let mut sibling = ChildGuard::spawn(std::process::Command::new("sleep").arg("30")).unwrap();
    let mut child = ChildGuard::spawn(
        std::process::Command::new("sh")
            .args(["-c", "trap '' TERM; sleep 30 & echo $!; wait"])
            .stdout(std::process::Stdio::piped()),
    )
    .unwrap();
    let descendant: u32 = std::io::BufReader::new(child.take_stdout().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let _rescue = Rescue(descendant);
    let timeout = Duration::from_secs(3);
    let start = host
        .process_start_identity(child.id(), timeout)
        .unwrap()
        .unwrap();
    assert_eq!(
        host.terminate_tree(
            child.id(),
            Some(std::time::UNIX_EPOCH),
            RunnerTerminationPolicy::RequireConfirmed,
            timeout
        ),
        Ok(RunnerTerminationOutcome::IdentityMismatch)
    );
    assert!(child.try_wait().unwrap().is_none());
    assert!(sibling.try_wait().unwrap().is_none());
    assert_eq!(
        host.terminate_tree(
            child.id(),
            Some(start),
            RunnerTerminationPolicy::RequireConfirmed,
            timeout
        ),
        Ok(RunnerTerminationOutcome::Terminated)
    );
    assert!(!child.wait().unwrap().success());
    let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
    let end = Instant::now() + timeout;
    while wefton_process::process_identity::process_exists(descendant)
        && !supervisor.process_zombie(descendant).unwrap()
    {
        assert!(Instant::now() < end, "descendant {descendant} survived");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        sibling.try_wait().unwrap().is_none(),
        "unrelated sibling must survive runner escalation"
    );
}
