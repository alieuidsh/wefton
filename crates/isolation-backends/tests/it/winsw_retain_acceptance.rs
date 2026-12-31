//! ACCEPTANCE:

#[cfg(windows)]
#[test]
fn mismatched_stdio_references_are_invalid_without_consuming_streams() {
    use crate::win_mxc_retained_acceptance::live::Scenario;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    let scenario = Scenario::new();
    let backend = scenario.bind();
    let started = scenario.started(backend.as_ref());
    let mut wrong = started.stdio_refs.clone();
    wrong.swap(1, 2);
    let error = backend
        .take_stdio(&scenario.request, &started.tree, &wrong)
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("retained_stdio_mismatch".into()))
    );
    assert!(error.message.contains("references do not match"));
    assert!(error.message.contains("參照不符"));
    let streams = backend
        .take_stdio(&scenario.request, &started.tree, &started.stdio_refs)
        .unwrap();
    let taken = backend
        .take_stdio(&scenario.request, &started.tree, &started.stdio_refs)
        .err()
        .unwrap();
    assert_eq!(taken.code, ErrorCode::PluginNotReady);
    assert!(taken.message.contains("already taken"));
    assert!(taken.message.contains("已被取用"));
    backend.close(&scenario.request, &started.tree).unwrap();
    drop(streams);
}

#[cfg(windows)]
#[test]
fn changed_executable_digest_is_refused_before_process_start() {
    use crate::win_mxc_retained_acceptance::live::Scenario;
    use wefton_contracts::platform_records::BackendLaunchResult;
    use wefton_foundation::core_error::JsonValue;

    let mut scenario = Scenario::new();
    scenario
        .request
        .policy
        .version_evidence
        .as_mut()
        .unwrap()
        .binary_hash = "f".repeat(64);
    let backend = scenario.bind();
    match backend.spawn(&scenario.request) {
        BackendLaunchResult::Refused(error) => {
            // Refused by name, before any process starts.
            assert_eq!(
                error.message_args.get("reason"),
                Some(&JsonValue::String("runtime_identity_changed".into()))
            );
            assert!(
                matches!(error.message_args.get("path"), Some(JsonValue::String(path)) if !path.is_empty()),
                "{error:?}"
            );
        }
        _ => panic!("unverified executable must not start"),
    }
}

#[cfg(windows)]
#[test]
fn expired_stop_does_not_claim_the_job_was_stopped() {
    use crate::win_mxc_retained_acceptance::live::Scenario;
    use wefton_foundation::core_error::JsonValue;

    let scenario = Scenario::new();
    let backend = scenario.bind();
    let started = scenario.started(backend.as_ref());
    let handle = wefton_process::win_process::open_process_wait_handle(started.tree.root_pid)
        .expect("hold the running child handle");
    let mut expired = scenario.request.clone();
    expired.deadline.remaining_ms = 0;
    let error = backend.stop(&expired, &started.tree).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("cleanup_unconfirmed".into()))
    );
    assert!(!handle.signaled(std::time::Duration::ZERO));
    backend.close(&scenario.request, &started.tree).unwrap();
}

#[cfg(windows)]
#[test]
fn preserves_unconfirmed_cleanup() {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use wefton_isolation_backends::win_mxc_os::{
        AccessClass, SpaceRoot, SpaceSpec, WinSpaceGrants, capture_identity,
        current_owner_identity, ledger_path_for, platform_effective_rights, profile_sid, reconcile,
    };

    const DATA: &str = "WINSW_UNCONFIRMED_DATA";
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    let data = std::env::var_os(DATA).map_or_else(
        || {
            std::env::temp_dir().join(format!(
                "winsw-unconfirmed-{:032x}",
                u128::from_ne_bytes(nonce)
            ))
        },
        PathBuf::from,
    );
    let root = data.join("work");
    if std::env::var_os(DATA).is_some() {
        let tag = format!("wefton-unconfirmed-{}", std::process::id());
        let sid = profile_sid(&tag).unwrap();
        let spec = SpaceSpec {
            profile_name: tag.clone(),
            sid,
            roots: vec![SpaceRoot {
                identity: capture_identity(&root).unwrap(),
                path: root,
                access: AccessClass::ReadWrite,
            }],
            owner: current_owner_identity().unwrap(),
            space_id: "unconfirmed-space".into(),
            run_id: "unconfirmed-run".into(),
            attempt_id: "unconfirmed-attempt".into(),
            data_root: data.clone(),
        };
        let _grant = WinSpaceGrants::acquire(spec).unwrap();
        std::fs::write(data.join("ready"), tag).unwrap();
        return;
    }
    std::fs::create_dir_all(&root).unwrap();
    let mut helper = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "winsw_retain_acceptance::preserves_unconfirmed_cleanup",
        ])
        .env(DATA, &data)
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = helper.try_wait().unwrap() {
            assert!(status.success(), "fixture owner failed");
            break;
        }
        assert!(Instant::now() < end, "fixture owner did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
    let tag = std::fs::read_to_string(data.join("ready")).unwrap();
    let sid = profile_sid(&tag).unwrap();
    let ledger = ledger_path_for(&data, &tag).unwrap();
    assert_ne!(platform_effective_rights(&root, &sid).unwrap() & 0x2, 0);
    let result = reconcile(&data).unwrap();
    assert!(
        result
            .retained
            .iter()
            .any(|item| item.reason == "job_teardown_unproven")
    );
    assert!(ledger.exists());
    assert_ne!(platform_effective_rights(&root, &sid).unwrap() & 0x2, 0);
    std::fs::remove_dir_all(data).unwrap();
}

#[cfg(windows)]
fn close_after_marker<T>(
    mut stdout: Box<dyn std::io::Read + Send>,
    timeout: std::time::Duration,
    close: impl FnOnce() -> T,
) -> (
    Result<std::io::Result<String>, std::sync::mpsc::RecvTimeoutError>,
    T,
) {
    use std::io::{BufRead, BufReader};
    use std::os::windows::io::AsRawHandle;
    use std::time::{Duration, Instant};
    use windows::Win32::{Foundation::HANDLE, System::IO::CancelSynchronousIo};

    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(&mut stdout)
            .read_line(&mut line)
            .map(|_| line);
        let _ = send.send(result);
        stdout // Keep the pipe alive through close, even on a fast read.
    });
    let marker = receive.recv_timeout(timeout);
    let closed = close();
    // A refused close can leave the writer alive before its first flush.
    // Retry cancellation across the race with the reader entering ReadFile.
    let end = Instant::now() + Duration::from_secs(60);
    while !reader.is_finished() {
        assert!(Instant::now() < end, "marker reader did not stop");
        // SAFETY: the join handle owns this thread until the join below.
        #[allow(unsafe_code)]
        unsafe {
            let _ = CancelSynchronousIo(HANDLE(reader.as_raw_handle()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(reader.join().unwrap());
    (marker, closed)
}

#[cfg(windows)]
#[test]
fn stalled_marker_reader_stops_even_when_close_is_refused() {
    use crate::win_mxc_retained_acceptance::live::Scenario;
    use std::time::Duration;

    let scenario = Scenario::new();
    let work = std::path::Path::new(&scenario.request.policy.approved_root_identities[0]);
    std::fs::write(work.join("stall-before-marker"), b"").unwrap();
    let backend = scenario.bind();
    let started = scenario.started(backend.as_ref());
    let child = backend
        .take_stdio(&scenario.request, &started.tree, &started.stdio_refs)
        .unwrap();
    let handle =
        wefton_process::win_process::open_process_wait_handle(started.tree.root_pid).unwrap();
    // Wait for the child's first write, so a slow launch cannot account for
    // the absent marker.
    let end = std::time::Instant::now() + Duration::from_secs(60);
    while !work.join("inside.txt").exists() && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut expired = scenario.request.clone();
    expired.deadline.remaining_ms = 0;
    let (marker, closed) = close_after_marker(child.stdout, Duration::from_millis(500), || {
        backend.close(&expired, &started.tree)
    });
    let alive = !handle.signaled(Duration::ZERO);
    backend.close(&scenario.request, &started.tree).unwrap();
    assert!(matches!(
        marker,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    assert!(work.join("inside.txt").is_file());
    assert!(closed.is_err() && alive);
}

#[cfg(windows)]
#[test]
fn approved_work_grant_is_removed_on_close() {
    use crate::win_mxc_retained_acceptance::live::Scenario;
    use wefton_isolation_backends::win_mxc_os::{platform_effective_rights, profile_sid};

    let scenario = Scenario::new();
    let backend = scenario.bind();
    let started = scenario.started(backend.as_ref());
    let data = std::path::Path::new(&scenario.request.scope.data_dir_identity);
    let work = std::path::Path::new(&scenario.request.policy.approved_root_identities[0]);
    let ledger = std::fs::read_dir(data.join("win-space-acl"))
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .expect("live grant ledger")
        .path();
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap();
    let sid = profile_sid(record["profile_name"].as_str().unwrap()).unwrap();
    assert_ne!(platform_effective_rights(work, &sid).unwrap() & 0x2, 0);
    assert_eq!(
        platform_effective_rights(&data.join("outside"), &sid).unwrap() & 0x2,
        0
    );
    let child = backend
        .take_stdio(&scenario.request, &started.tree, &started.stdio_refs)
        .unwrap();
    // The child flushes this marker after attempting both writes, then
    // waits on stdin. Keep its pipes alive through close.
    let (marker, closed) =
        close_after_marker(child.stdout, std::time::Duration::from_secs(10), || {
            backend.close(&scenario.request, &started.tree)
        });
    closed.unwrap();
    assert_eq!(
        marker.expect("missing write marker").unwrap().trim(),
        "true:true"
    );
    backend.close(&scenario.request, &started.tree).unwrap();
    let mut wrong = started.tree.clone();
    wrong.root_start_identity.push('x');
    assert!(backend.close(&scenario.request, &wrong).is_err());
    drop((child.stdin, child.stderr));
    assert!(!ledger.exists());
    assert_eq!(platform_effective_rights(work, &sid).unwrap() & 0x2, 0);
}
