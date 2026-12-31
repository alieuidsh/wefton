use crate::common::win_probe::request;

use wefton_contracts::platform_records::BackendProbeStatus;

#[cfg(not(target_os = "windows"))]
#[test]
fn w1_off_windows_collect_is_unsupported_with_reasons() {
    use WinLaunchCapability::{AppContainer, JobObjects, Junctions};
    use wefton_contracts::platform_records::BackendProbeResult;
    use wefton_foundation::core_error::WeftonError;
    use wefton_isolation_backends::win_probe_launch::{
        REASON_UNSUPPORTED_OS, WinLaunchCapability, collect_win_launch_checks, map_win_launch_probe,
    };
    fn expect_result(r: Result<BackendProbeResult, WeftonError>) -> BackendProbeResult {
        match r {
            Ok(result) => result,
            Err(error) => panic!("expected a probe result, got error {:?}", error.code),
        }
    }
    fn fix_keys(result: &BackendProbeResult) -> Vec<&str> {
        result.fix_keys.iter().map(String::as_str).collect()
    }
    let collected = collect_win_launch_checks("w1-off-windows", 10_000);
    assert!(!collected.timed_out);
    assert_eq!(collected.checks.len(), 3);
    for check in &collected.checks {
        assert!(!check.supported);
        assert_eq!(check.reason, REASON_UNSUPPORTED_OS);
    }
    let result = expect_result(map_win_launch_probe(
        &request(
            "w1-13",
            &["appcontainer", "job_objects", "junctions"],
            10_000,
            "1.0.0",
        ),
        &collected,
    ));
    assert_eq!(result.status, BackendProbeStatus::Unsupported);
    assert_eq!(
        fix_keys(&result),
        vec![
            AppContainer.remedy_key(),
            JobObjects.remedy_key(),
            Junctions.remedy_key()
        ]
    );
}

#[cfg(target_os = "windows")]
fn temp_entries_for_tag(tag: &str) -> std::collections::BTreeSet<String> {
    std::fs::read_dir(std::env::temp_dir())
        .expect("temp dir lists")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(tag))
        .collect()
}

#[cfg(target_os = "windows")]
fn delete_profile_if_present(tag: &str) {
    use wefton_isolation_backends::win_probe_os::ensure_appcontainer_profile_absent;
    let _ = ensure_appcontainer_profile_absent(tag);
}

#[cfg(target_os = "windows")]
#[test]
fn w1_live_probe_returns_bounded_and_clean() {
    use wefton_execution_ports::isolation_backend::IsolationBackend;
    use wefton_isolation_backends::win_launch::WindowsMxcBackend;
    use wefton_isolation_backends::win_probe_launch::{probe_tag, win_launch_probe_bound_ms};
    let request_id = "w1-live-probe-1";
    let tag = probe_tag(request_id);
    delete_profile_if_present(&tag);
    let req = request(
        request_id,
        &["appcontainer", "job_objects", "junctions"],
        10_000,
        "1.0.0",
    );
    let before = temp_entries_for_tag(&tag);
    let start = std::time::Instant::now();
    let result = match WindowsMxcBackend.probe(&req) {
        Ok(result) => result,
        Err(error) => panic!("live probe must return, got {:?}", error.code),
    };
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_millis() < win_launch_probe_bound_ms() as u128,
        "probe exceeded its bound: {elapsed:?}"
    );
    assert_eq!(temp_entries_for_tag(&tag), before);
    if !wefton_isolation_backends::win_probe_os::ensure_appcontainer_profile_absent(&probe_tag(
        request_id,
    )) {
        panic!(
            "probe left AppContainer profile behind: {} status={:?} caps={:?}",
            probe_tag(request_id),
            result.status,
            result
                .capabilities
                .iter()
                .map(|entry| (&entry.name, &entry.level, &entry.evidence_ref))
                .collect::<Vec<_>>()
        );
    }
    if result.status != BackendProbeStatus::Supported {
        assert!(!result.fix_keys.is_empty());
    }
    let checked: Vec<&str> = result
        .capabilities
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(checked, req.required_capabilities);

    use wefton_isolation_backends::win_probe_launch::{
        collect_restricted_launch_checks, map_restricted_launch_probe,
    };
    let restricted = request("w1-restricted", &["job_objects"], 10_000, "1.0.0");
    let outcome = collect_restricted_launch_checks(restricted.deadline.remaining_ms);
    let result = map_restricted_launch_probe(&restricted, &outcome).unwrap();
    assert_eq!(result.capabilities.len(), 1);
    assert_eq!(result.capabilities[0].name, "job_objects");
    if result.status != BackendProbeStatus::Supported {
        assert!(!result.fix_keys.is_empty());
    }
}
