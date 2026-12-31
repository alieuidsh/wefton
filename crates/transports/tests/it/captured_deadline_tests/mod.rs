use super::*;

#[cfg(target_os = "linux")]
fn native_request(
    command: &str,
    args: &[&str],
    timeout_ms: u64,
    spawn_timeout_ms: Option<u64>,
) -> CaptureRequest {
    CaptureRequest {
        command: command.to_string(),
        argv: args.iter().map(|arg| arg.to_string()).collect(),
        cwd: std::env::temp_dir(),
        env: ChildEnvironment::new(),
        exact_env: false,
        input: None,
        timeout_ms,
        spawn_timeout_ms,
        max_output_bytes: None,
        result_grace_ms: 0,
        stop_on_result: false,
        result_is_json: false,
        result_event: None,
        event_type_field: None,
        fallback_type_field: None,
    }
}

#[cfg(target_os = "linux")]
fn proc_has_marker(marker: &str) -> bool {
    debug_assert!(!marker.is_empty());
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str() else {
            continue;
        };
        if !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if cmdline
            .windows(marker.len())
            .any(|window| window == marker.as_bytes())
        {
            return true;
        }
    }
    false
}

#[test]
fn csd_l11_lost_child_is_exec_failed() {
    let mut process = FakeProcess::new(vec![Step::Eof], vec![Step::Eof], None);
    process.lost = true;
    let parent = ChildEnvironment::new();
    let mut obs = RecObs::default();
    let result = run_captured(
        &process,
        &parent,
        &request(500),
        &FakeCancel::never(),
        &mut obs,
    )
    .expect("lost child settles as timed out");
    assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    assert_eq!(result.exit_code, None);
    assert_eq!(process.close_requests().len(), 1);
}

#[test]
fn b4_captured_child_flood_bounded() {
    let process = FakeProcess::new(vec![Step::Lines], vec![Step::Hold], None);
    let req = CaptureRequest {
        max_output_bytes: Some(1_048_576),
        ..request(3_000)
    };
    let mut obs = RecObs::default();
    let result = run(&process, &req, &mut obs);
    assert!(matches!(
        result.outcome,
        CaptureOutcome::OutputLimit | CaptureOutcome::TimedOut
    ));
    assert!(result.stdout.len() <= 1_048_576);
    assert!(!obs.events.is_empty());
    let numbers: Vec<i64> = obs.events.iter().filter_map(seq_of).collect();
    let mut unique = numbers.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), numbers.len());
    assert_eq!(numbers.len(), obs.events.len());
    assert_eq!(process.close_requests().len(), 1);
}

#[cfg(all(feature = "test-runtime", debug_assertions))]
#[test]
fn csd_l5_reader_start_failure_kills_tree() {
    let process = hold();
    wefton_transports::captured_child::test_fail_next_reader_start();
    let parent = ChildEnvironment::new();
    let mut obs = RecObs::default();

    let result = run_captured(
        &process,
        &parent,
        &request(500),
        &FakeCancel::never(),
        &mut obs,
    )
    .expect("reader start failure settles as a spawn error");
    assert_eq!(result.outcome, CaptureOutcome::SpawnError);
    assert_eq!(process.spawn_count(), 1);
    assert_eq!(process.close_requests().len(), 1);
    assert_eq!(process.close_requests()[0].mode, TreeCloseMode::Cancel);
}

#[cfg(target_os = "linux")]
#[test]
fn csd_silent_child_run_deadline() {
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let parent = ChildEnvironment::new();
    let mut obs = RecObs::default();

    let marker = format!("csd-silent-{}", std::process::id());
    let script = format!("/bin/sleep 30 # {marker}");
    let result = run_captured(
        &process,
        &parent,
        &native_request("/bin/sh", &["-c", script.as_str()], 200, None),
        &FakeCancel::never(),
        &mut obs,
    )
    .expect("silent child settles as timed out");
    assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    assert_eq!(result.exit_code, None);
    assert!(result.stdout.is_empty());
    assert!(!proc_has_marker(&marker), "timed-out tree must be killed");
}

#[test]
fn cleanup_unconfirmed_is_surfaced_on_timeout() {
    let mut process = hold();
    process.close_unconfirmed = true;
    let parent = ChildEnvironment::new();
    let mut obs = RecObs::default();
    let result = run_captured(
        &process,
        &parent,
        &request(500),
        &FakeCancel::never(),
        &mut obs,
    )
    .expect("timeout still settles");
    assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    assert!(matches!(
        result.cleanup,
        wefton_execution_ports::bounded_run::BoundedCleanup::Unconfirmed(_)
    ));
    assert_eq!(process.close_requests().len(), 1);
    assert_eq!(process.close_requests()[0].mode, TreeCloseMode::Cancel);
}

#[cfg(target_os = "linux")]
#[test]
fn natural_exit_reaps_the_owned_root() {
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let result = run_captured(
        &process,
        &ChildEnvironment::new(),
        &native_request("/bin/sh", &["-c", "echo $$"], 5_000, None),
        &FakeCancel::never(),
        &mut RecObs::default(),
    )
    .unwrap();
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(
        result.cleanup,
        wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead
    );
    let pid = result.stdout.trim().parse::<u32>().unwrap();
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

// A short-lived child on the Windows job supervisor. The job keeps the tree
// observable only while the capture holds the child's pipes, so the capture
// must hold them until it has collected the exit and closed the tree: the
// natural exit is collected (not waited out to the deadline) and the close is
// verified, as on Linux. Repeated because the readers race the supervisor.
// Process start on a loaded host can take seconds, so the deadline is wide and
// no wall-clock bound is asserted.
#[cfg(windows)]
#[test]
fn windows_natural_exit_is_collected_before_the_deadline() {
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let cmd = format!(r"{system_root}\System32\cmd.exe");
    for attempt in 0..8 {
        let request = CaptureRequest {
            command: cmd.clone(),
            argv: ["/d", "/c", "echo captured"]
                .iter()
                .map(|arg| arg.to_string())
                .collect(),
            cwd: std::env::temp_dir(),
            env: ChildEnvironment::new(),
            exact_env: false,
            input: None,
            timeout_ms: 30_000,
            spawn_timeout_ms: None,
            max_output_bytes: None,
            result_grace_ms: 0,
            stop_on_result: false,
            result_is_json: false,
            result_event: None,
            event_type_field: None,
            fallback_type_field: None,
        };
        let started = Instant::now();
        let result = run_captured(
            &process,
            &ChildEnvironment::new(),
            &request,
            &FakeCancel::never(),
            &mut RecObs::default(),
        )
        .unwrap();
        assert_eq!(
            result.outcome,
            CaptureOutcome::Exited,
            "attempt {attempt}: {:?} after {:?}",
            result.outcome,
            started.elapsed()
        );
        assert_eq!(result.exit_code, Some(0), "attempt {attempt}");
        assert_eq!(result.stdout.trim(), "captured", "attempt {attempt}");
        assert_eq!(
            result.cleanup,
            wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead,
            "attempt {attempt}"
        );
    }
}
