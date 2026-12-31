//! Native launch fixtures, relay unwind, caps, and login-bound checks.
use super::*;

#[test]
fn relay_unwind() {
    let mut full = spawn_request();
    full.policy.network.mode = NetworkMode::Full;
    full.policy.network.domain_policy_ref = Some("signed-endpoints-fixture".to_string());
    let planned = plan::build_mxc_plan(&full).expect("full plan seals with endpoints");
    assert!(planned.proxy_required);
    assert_eq!(
        planned.signed_endpoint_ref.as_deref(),
        Some("signed-endpoints-fixture")
    );
    let none = plan::build_mxc_plan(&spawn_request()).expect("none plan seals");
    assert!(!none.proxy_required);
    assert_eq!(none.network_posture, plan::PlanNetworkPosture::Deny);

    #[cfg(target_os = "windows")]
    windows_relay_unwind();
    println!("WINLIFT_PLAN relay_unwind PASS");
}

#[cfg(windows)]
fn bind_native_fixture(
    request: &BackendSpawnRequest,
) -> Arc<dyn wefton_execution_ports::isolation_backend::RetainedBackend> {
    use wefton_execution_ports::isolation_backend::RetainedBackendFactory;
    let owner = Arc::new(FakeOwner {
        work: request.work.clone(),
        lease_id: request.lease.lease_id.clone(),
    });
    wefton_isolation_backends::win_mxc_retained::WinMxcRetainedFactory::default()
        .bind(request, owner, Arc::new(FakeProcess::default()))
        .expect("fixture context binds")
}

#[cfg(windows)]
fn bind_policy_fixture(
    request: &BackendSpawnRequest,
) -> Arc<dyn wefton_execution_ports::isolation_backend::RetainedBackend> {
    use wefton_execution_ports::isolation_backend::RetainedBackendFactory;
    let issued = request.clone();
    let factory = wefton_isolation_backends::win_mxc_retained::PolicyBoundWindowsFactory::new(
        move |current, _, _| {
            assert_eq!(current, &issued);
            Ok(())
        },
    );
    let owner = Arc::new(FakeOwner {
        work: request.work.clone(),
        lease_id: request.lease.lease_id.clone(),
    });
    factory
        .bind(request, owner, Arc::new(FakeProcess::default()))
        .expect("approved fixture binds")
}

#[cfg(windows)]
fn assert_native_refusal(
    backend: &dyn wefton_execution_ports::isolation_backend::RetainedBackend,
    request: &BackendSpawnRequest,
    class: PlatformErrorClass,
    reason: &str,
) {
    let BackendLaunchResult::Refused(error) = backend.spawn(request) else {
        panic!("no native child may start without complete authorization");
    };
    assert_eq!(error.class, class);
    assert_eq!(
        error.message_args.get("reason"),
        Some(&JsonValue::String(reason.into()))
    );
    let tag = wefton_isolation_backends::win_launch::retained_profile_tag(
        &request.request_id,
        std::process::id(),
    );
    assert!(wefton_isolation_backends::win_mxc_os::no_leftovers(&tag));
}

#[cfg(windows)]
fn windows_relay_unwind() {
    let (root, mut request) = native_fixture();
    let now = plan::host_now_utc_secs();
    request.policy.network.mode = NetworkMode::Full;
    request.policy.network.domain_policy_ref = Some("signed-endpoints-fixture".into());
    write_approval(root.path(), &root.path().join("dedicated"), now + 60);
    let bound = bind_native_fixture(&request);
    // A full-network launch starts no relay, so the endpoint list is not what refuses it: the
    // unlaunchable fixture is, and the refused launch releases its binding.
    assert_native_refusal(
        bound.as_ref(),
        &request,
        PlatformErrorClass::Unsupported,
        "windows_containment_unverified",
    );
    assert_native_refusal(
        bound.as_ref(),
        &request,
        PlatformErrorClass::InvalidInput,
        "retained_bind_released",
    );
    drop(bound);
    drop(root);

    let (root, request) = launchable_native_fixture();
    let expiry = plan::host_now_utc_secs() + 3;
    write_approval(root.path(), &root.path().join("dedicated"), expiry);
    let bound = bind_policy_fixture(&request);
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while plan::host_now_utc_secs() < expiry {
        assert!(
            std::time::Instant::now() < limit,
            "fixture clock did not reach expiry"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert_native_refusal(
        bound.as_ref(),
        &request,
        PlatformErrorClass::PolicyDenied,
        "approval_expired",
    );
}

#[test]
fn policy_caps() {
    let caps = plan::order_caps();
    assert_eq!(caps.job_max_processes, 32);
    assert_eq!(caps.job_max_committed_bytes, 6 * 1024 * 1024 * 1024);
    assert!(caps.job_kill_on_close);
    assert_eq!(caps.turn_max_ms, 30 * 60 * 1000);
    assert_eq!(caps.launch_bound_ms, plan::LAUNCH_CONTROL_BOUND_MS);
    assert_eq!(caps.cleanup_verify_ms, 5_000);
    assert_eq!(caps.transcript_max_bytes, 8 * 1024 * 1024);
    assert_eq!(caps.stderr_max_bytes, 1024 * 1024);
    assert_eq!(caps.disk_free_floor_bytes, 20 * 1024 * 1024 * 1024);
    assert_eq!(caps.run_root_allowance_bytes, 8 * 1024 * 1024 * 1024);
    assert_eq!(caps.disk_sample_ms, 2_000);
    assert_eq!(caps.clone_bound_ms, 120_000);
    assert_eq!(caps.bundle_max_bytes, 16 * 1024 * 1024);
    assert_eq!(caps.bundle_bound_ms, 60_000);

    let mut widened = spawn_request();
    widened.policy.effective_limits.insert(
        "job_max_processes".to_string(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(9999)),
    );
    let planned = plan::build_mxc_plan(&widened).expect("plan seals over caller limits");
    assert_eq!(planned.enforced_caps, plan::order_caps());
    println!("WINLIFT_PLAN plan_compose_ms={}", planned.compose_ms);

    #[cfg(target_os = "windows")]
    windows_policy_caps();
    println!("WINLIFT_PLAN policy_caps PASS");
}

#[cfg(windows)]
fn windows_policy_caps() {
    let job = wefton_process::win_process::create_job().expect("native checked Job");
    let observed = wefton_process::win_process::job_snapshot(&job).expect("owned Job limits");
    assert!(observed.kill_on_close);
    assert_eq!(observed.limits.max_active_processes, 32);
    assert_eq!(observed.limits.job_memory_bytes, 6 * 1024 * 1024 * 1024);
    assert!(matches!(wefton_process::win_process::job_cpu_rate(&job),
        Some((flags, 1250)) if flags & 5 == 5));
    let (root, request) = native_fixture();
    let now = plan::host_now_utc_secs();
    write_approval(root.path(), &root.path().join("dedicated"), now + 60);
    let mut other_lease = request.clone();
    other_lease.lease.lease_id.push_str("-other");
    let bound = bind_native_fixture(&other_lease);
    assert_native_refusal(
        bound.as_ref(),
        &other_lease,
        PlatformErrorClass::PolicyDenied,
        "windows_login_lease_mismatch",
    );
    let bound = bind_native_fixture(&request);
    let started = std::time::Instant::now();
    assert_native_refusal(
        bound.as_ref(),
        &request,
        PlatformErrorClass::Unsupported,
        "windows_containment_unverified",
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
    drop(bound);
    let bound = bind_native_fixture(&request);
    let home = root.path().join("dedicated");
    std::fs::rename(&home, root.path().join("retired")).unwrap();
    std::fs::create_dir(&home).unwrap();
    harden_owner_only(&home);
    assert_native_refusal(
        bound.as_ref(),
        &request,
        PlatformErrorClass::PolicyDenied,
        "approval_mismatch",
    );
    drop(bound);
    drop(root);

    let (root, request) = launchable_native_fixture();
    let home = root.path().join("dedicated");
    write_approval(root.path(), &home, plan::host_now_utc_secs() + 60);
    let bound = bind_policy_fixture(&request);
    let started = match bound.spawn(&request) {
        BackendLaunchResult::Started(started) => started,
        other => panic!("checked native fixture did not start: {other:?}"),
    };
    assert!(started.tree.root_pid > 0);
    assert_eq!(started.stdio_refs.len(), 3);
    let process = wefton_process::win_process::open_process_wait_handle(started.tree.root_pid)
        .expect("open the retained root process");
    assert_eq!(
        wefton_process::win_process::process_priority_class_by_pid(started.tree.root_pid)
            .expect("read the retained root priority"),
        0x4000
    );
    let mut streams = bound
        .take_stdio(&request, &started.tree, &started.stdio_refs)
        .expect("owned stdio");
    assert_eq!(streams.tree, started.tree);
    let stdout = find_child_line(streams.stdout, "WINLIFT_STDOUT_PROOF");
    let stderr = find_child_line(streams.stderr, "WINLIFT_STDERR_PROOF");
    streams
        .stdin
        .write_all(b"@echo off\r\nset PLAN_PROBE=PROOF\r\necho WINLIFT_STDOUT_%PLAN_PROBE%\r\necho WINLIFT_STDERR_%PLAN_PROBE% 1>&2\r\n")
        .expect("write commands through retained stdin");
    for (name, output) in [("stdout", &stdout), ("stderr", &stderr)] {
        match output
            .found
            .recv_timeout(std::time::Duration::from_secs(60))
        {
            Ok(Ok(())) => {}
            Ok(Err(sample)) => panic!(
                "the live child did not send the marker through retained {name}, sample={:?}",
                String::from_utf8_lossy(&sample)
            ),
            Err(error) => panic!("waiting for the retained {name} marker: {error}"),
        }
    }
    assert!(!process.signaled(std::time::Duration::ZERO));
    // The red list is held for the job's life; its ledger record is what close releases.
    let ledger = root
        .path()
        .join(wefton_isolation_backends::win_red_list::LEDGER_DIR);
    let records: Vec<_> = std::fs::read_dir(&ledger)
        .expect("the red-list ledger of the running launch")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    let displaced = record.with_extension("held");
    std::fs::rename(record, &displaced).expect("displace the red-list record before close");
    let closed = bound.close(&request, &started.tree);
    std::fs::rename(&displaced, record).expect("restore the record for retry");
    let refused = closed.expect_err("close must refuse a red-list record it cannot release");
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("red_list_ledger_damaged".into()))
    );
    assert!(process.signaled(std::time::Duration::ZERO));
    bound
        .close(&request, &started.tree)
        .expect("job close and red-list release");
    assert!(process.signaled(std::time::Duration::ZERO));
    let audit = wefton_isolation_backends::win_red_list::audit(root.path()).expect("ledger");
    assert_eq!((audit.running, audit.ended), (0, 0), "{audit:?}");
    assert!(audit.damaged.is_empty(), "{audit:?}");
}

#[cfg(windows)]
struct ChildLine {
    found: std::sync::mpsc::Receiver<Result<(), Vec<u8>>>,
    _hold: std::sync::mpsc::Sender<()>,
}

#[cfg(windows)]
fn find_child_line(stream: Box<dyn std::io::Read + Send>, marker: &'static str) -> ChildLine {
    use std::io::BufRead;
    let (publish, found) = std::sync::mpsc::channel();
    let (_hold, release) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stream);
        let mut line = Vec::new();
        let mut sample = Vec::new();
        while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            if line.trim_ascii_end().ends_with(marker.as_bytes()) {
                let _ = publish.send(Ok(()));
                let _ = release.recv();
                return;
            }
            sample.extend(line.iter().take(256_usize.saturating_sub(sample.len())));
            line.clear();
        }
        let _ = publish.send(Err(sample));
    });
    ChildLine { found, _hold }
}

/// A missing Codex sign-in or login folder refuses with `login_missing` in one bilingual line
/// that names the sign-in step; a login folder or file someone holds with no sharing never
/// keeps the login check past the launch bound.
#[cfg(target_os = "windows")]
#[test]
fn a_missing_or_held_codex_login_answers_within_the_launch_bound() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir().expect("fixture root");
    let now = plan::host_now_utc_secs();
    let bound = std::time::Duration::from_millis(plan::LAUNCH_CONTROL_BOUND_MS);
    let check = |data: &std::path::Path, lease: &str| {
        let started = std::time::Instant::now();
        let result = plan::select_and_stage_codex_login(data, lease, now);
        assert!(
            started.elapsed() < bound,
            "{lease}: {:?}",
            started.elapsed()
        );
        drop(plan::take_staged_windows_login(lease, plan::host_now_ms()));
        result.err()
    };
    let names_sign_in = |error: &WeftonError| {
        assert_eq!(reason_of(error), "login_missing");
        assert!(!error.message.contains('\n'), "{}", error.message);
        assert_eq!(
            error.message.matches("wefton login codex").count(),
            2,
            "both languages name the sign-in step: {}",
            error.message
        );
    };

    let unsigned = root.path().join("unsigned");
    std::fs::create_dir(&unsigned).expect("data dir");
    names_sign_in(&check(&unsigned, "lease-unsigned").expect("refused"));

    let dedicated = root.path().join("login-codex");
    std::fs::create_dir(&dedicated).expect("dedicated dir");
    std::fs::write(dedicated.join("auth.json"), "{\"fixture\":1}").expect("auth file");
    harden_owner_only(&dedicated.join("auth.json"));
    harden_owner_only(&dedicated);
    let data = root.path().join("data");
    std::fs::create_dir(&data).expect("data dir");
    write_approval(&data, &dedicated, now + 3600);

    // The login file held with no sharing at all, then the folder itself.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dedicated.join("auth.json"))
        .expect("hold the login file");
    let held_file = check(&data, "lease-held-file");
    drop(file);
    let folder = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .custom_flags(0x0200_0000)
        .open(&dedicated)
        .expect("hold the login folder");
    let held_folder = check(&data, "lease-held-folder");
    drop(folder);
    for error in [held_file, held_folder].iter().flatten() {
        assert!(!error.message.contains('\n'), "{}", error.message);
    }

    std::fs::remove_file(dedicated.join("auth.json")).expect("remove the login file");
    names_sign_in(&check(&data, "lease-no-file").expect("refused"));
    std::fs::remove_dir(&dedicated).expect("remove the login folder");
    names_sign_in(&check(&data, "lease-no-folder").expect("refused"));
}
