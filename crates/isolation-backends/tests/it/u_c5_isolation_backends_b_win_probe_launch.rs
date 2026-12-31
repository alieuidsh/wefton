use crate::common::win_probe::request;

use wefton_contracts::platform_records::{BackendProbeResult, BackendProbeStatus};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::win_probe_launch::{
    BACKEND_ID, EVIDENCE_SKIPPED, PROBE_BOUND_ENV, PROBE_BOUND_MAX_MS, PROBE_BOUND_MIN_MS,
    PROBE_BOUND_MS, REASON_DEADLINE, WinLaunchCapability, WinLaunchCheck, WinLaunchOutcome,
    launch_check_refusal, map_restricted_launch_probe, map_win_launch_probe, probe_bound_from,
    win_launch_probe_bound_ms,
};

use WinLaunchCapability::{AppContainer, JobObjects, Junctions};

fn all_supported() -> Vec<WinLaunchCheck> {
    vec![
        WinLaunchCheck::supported(AppContainer, "appcontainer-create-delete"),
        WinLaunchCheck::supported(JobObjects, "jobobject-kill-on-close+nested-build-9200"),
        WinLaunchCheck::supported(Junctions, "junction-readback"),
    ]
}

fn outcome(checks: Vec<WinLaunchCheck>, timed_out: bool) -> WinLaunchOutcome {
    WinLaunchOutcome { checks, timed_out }
}

fn expect_result(r: Result<BackendProbeResult, WeftonError>) -> BackendProbeResult {
    match r {
        Ok(result) => result,
        Err(error) => panic!("expected a probe result, got error {:?}", error.code),
    }
}

fn expect_error(r: Result<BackendProbeResult, WeftonError>) -> WeftonError {
    match r {
        Ok(_) => panic!("expected a refusal, got a value"),
        Err(error) => error,
    }
}

fn fix_keys(result: &BackendProbeResult) -> Vec<&str> {
    result.fix_keys.iter().map(String::as_str).collect()
}

#[test]
fn w1_default_bound_is_30s() {
    assert_eq!(win_launch_probe_bound_ms(), 30_000);
    assert_eq!(PROBE_BOUND_MS, 30_000);
}

#[test]
fn w1_bound_is_configurable_within_sane_limits() {
    assert_eq!(PROBE_BOUND_ENV, "WEFTON_LAUNCH_CHECK_TIMEOUT_MS");
    assert_eq!(probe_bound_from(None), PROBE_BOUND_MS);
    assert_eq!(probe_bound_from(Some("30000")), 30_000);
    assert_eq!(probe_bound_from(Some(" 20000 ")), 20_000);
    assert_eq!(probe_bound_from(Some("5")), PROBE_BOUND_MIN_MS);
    assert_eq!(probe_bound_from(Some("0")), PROBE_BOUND_MIN_MS);
    assert_eq!(probe_bound_from(Some("99999999999")), PROBE_BOUND_MAX_MS);
    for bad in ["", "abc", "-1", "1.5", "10s"] {
        assert_eq!(probe_bound_from(Some(bad)), PROBE_BOUND_MS, "{bad:?}");
    }
}

#[test]
fn restricted_launch_probe_needs_only_job_objects() {
    let req = request("rt-1", &["job_objects"], 10_000, "1.0");
    let map = |checks: Vec<WinLaunchCheck>, timed_out: bool| {
        expect_result(map_restricted_launch_probe(
            &req,
            &outcome(checks, timed_out),
        ))
    };
    let jobs = || WinLaunchCheck::supported(JobObjects, "jobobject-nested-assign+kill-on-close");
    let supported = map(vec![jobs()], false);
    assert_eq!(supported.status, BackendProbeStatus::Supported);
    assert!(supported.fix_keys.is_empty());
    assert_eq!(supported.capabilities.len(), 1);
    let without_appcontainer = map(
        vec![
            WinLaunchCheck::missing(AppContainer, AppContainer.unavailable_reason(), "gone"),
            jobs(),
            WinLaunchCheck::missing(Junctions, Junctions.unavailable_reason(), "gone"),
        ],
        false,
    );
    assert_eq!(without_appcontainer.status, BackendProbeStatus::Supported);
    let refused = map(
        vec![WinLaunchCheck::missing(
            JobObjects,
            JobObjects.unavailable_reason(),
            "nesting-failed",
        )],
        false,
    );
    assert_eq!(refused.status, BackendProbeStatus::Unsupported);
    assert_eq!(fix_keys(&refused), vec![JobObjects.remedy_key()]);
    let slow = map(
        vec![WinLaunchCheck::missing(
            JobObjects,
            REASON_DEADLINE,
            "job-objects-timeout",
        )],
        true,
    );
    assert_eq!(slow.status, BackendProbeStatus::Unconfirmed);
    assert_eq!(
        fix_keys(&slow),
        vec![JobObjects.remedy_key(), "win_launch.remedy.deadline"]
    );
    assert_eq!(map(vec![], false).status, BackendProbeStatus::Unconfirmed);
}

#[test]
fn w1_all_supported() {
    let req = request(
        "w1-1",
        &["appcontainer", "job_objects", "junctions"],
        10_000,
        "1.0",
    );
    let result = expect_result(map_win_launch_probe(&req, &outcome(all_supported(), false)));
    assert_eq!(result.status, BackendProbeStatus::Supported);
    assert!(result.fix_keys.is_empty());
    assert_eq!(result.backend_id, BACKEND_ID);
    assert_eq!(result.interface_revision, "S15-IF-2");
    assert_eq!(result.schema_version, 1);
    assert_eq!(result.request_id, req.request_id);
    assert_eq!(result.capabilities.len(), 3);
}

#[test]
fn w1_missing_appcontainer_has_its_reason() {
    let mut checks = all_supported();
    checks[0] = WinLaunchCheck::missing(
        AppContainer,
        AppContainer.unavailable_reason(),
        "appcontainer-create-failed",
    );
    let result = expect_result(map_win_launch_probe(
        &request("w1-2", &["appcontainer"], 10_000, "1.0"),
        &outcome(checks, false),
    ));
    assert_eq!(result.status, BackendProbeStatus::Unsupported);
    assert_eq!(fix_keys(&result), vec![AppContainer.remedy_key()]);
}

#[test]
fn w1_missing_job_objects_has_its_reason() {
    let mut checks = all_supported();
    checks[1] = WinLaunchCheck::missing(
        JobObjects,
        JobObjects.unavailable_reason(),
        "jobobject-create-failed",
    );
    let result = expect_result(map_win_launch_probe(
        &request("w1-3", &["job_objects"], 10_000, "1.0"),
        &outcome(checks, false),
    ));
    assert_eq!(result.status, BackendProbeStatus::Unsupported);
    assert_eq!(fix_keys(&result), vec![JobObjects.remedy_key()]);
}

#[test]
fn w1_missing_junctions_has_its_reason() {
    let mut checks = all_supported();
    checks[2] = WinLaunchCheck::missing(
        Junctions,
        Junctions.unavailable_reason(),
        "junction-mklink-failed",
    );
    let result = expect_result(map_win_launch_probe(
        &request("w1-4", &["junctions"], 10_000, "1.0"),
        &outcome(checks, false),
    ));
    assert_eq!(result.status, BackendProbeStatus::Unsupported);
    assert_eq!(fix_keys(&result), vec![Junctions.remedy_key()]);
}

#[test]
fn w1_two_missing_carry_both_reasons() {
    let checks = vec![
        WinLaunchCheck::missing(
            AppContainer,
            AppContainer.unavailable_reason(),
            "appcontainer-create-failed",
        ),
        WinLaunchCheck::supported(JobObjects, "jobobject-kill-on-close+nested-build-9200"),
        WinLaunchCheck::missing(
            Junctions,
            Junctions.unavailable_reason(),
            "junction-create-failed",
        ),
    ];
    let result = expect_result(map_win_launch_probe(
        &request("w1-5", &["appcontainer", "junctions"], 10_000, "1.0"),
        &outcome(checks, false),
    ));
    assert_eq!(result.status, BackendProbeStatus::Unsupported);
    assert_eq!(
        fix_keys(&result),
        vec![AppContainer.remedy_key(), Junctions.remedy_key()]
    );
}

#[test]
fn w1_probe_timeout_is_unconfirmed_with_deadline_reason() {
    let result = expect_result(map_win_launch_probe(
        &request(
            "w1-6",
            &["appcontainer", "job_objects", "junctions"],
            10_000,
            "1.0",
        ),
        &outcome(all_supported(), true),
    ));
    assert_eq!(result.status, BackendProbeStatus::Unconfirmed);
    assert_eq!(fix_keys(&result), vec!["win_launch.remedy.deadline"]);
}

#[test]
fn w1_timeout_with_missing_stays_unconfirmed_with_both_reasons() {
    let mut checks = all_supported();
    checks[1] = WinLaunchCheck::missing(JobObjects, REASON_DEADLINE, "job-objects-timeout");
    let result = expect_result(map_win_launch_probe(
        &request("w1-7", &["job_objects"], 10_000, "1.0"),
        &outcome(checks, true),
    ));
    assert_eq!(result.status, BackendProbeStatus::Unconfirmed);
    assert_eq!(
        fix_keys(&result),
        vec![JobObjects.remedy_key(), "win_launch.remedy.deadline"]
    );
}

#[test]
fn w1_incomplete_check_set_is_unconfirmed() {
    let checks = vec![WinLaunchCheck::supported(
        AppContainer,
        "appcontainer-create-delete",
    )];
    let result = expect_result(map_win_launch_probe(
        &request("w1-8", &["appcontainer"], 10_000, "1.0"),
        &outcome(checks, false),
    ));
    assert_eq!(result.status, BackendProbeStatus::Unconfirmed);
    assert_eq!(
        fix_keys(&result),
        vec![JobObjects.remedy_key(), Junctions.remedy_key()]
    );
}

#[test]
fn w1_expired_deadline_refuses_before_mapping() {
    let error = expect_error(map_win_launch_probe(
        &request("w1-9", &[], 0, "1.0"),
        &outcome(all_supported(), false),
    ));
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(REASON_DEADLINE.to_string()))
    );
}

#[test]
fn w1_absolute_deadline_past_refuses() {
    let mut req = request("w1-10", &[], 10_000, "1.0");
    req.deadline.absolute_not_after_utc =
        Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1));
    let error = expect_error(map_win_launch_probe(&req, &outcome(all_supported(), false)));
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(REASON_DEADLINE.to_string()))
    );
}

#[test]
fn w1_future_absolute_deadline_is_a_control() {
    let mut req = request("w1-11", &["appcontainer"], 10_000, "1.0");
    req.deadline.absolute_not_after_utc =
        Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(4_102_444_800));
    let result = expect_result(map_win_launch_probe(&req, &outcome(all_supported(), false)));
    assert_eq!(result.status, BackendProbeStatus::Supported);
}

#[test]
fn w1_evidence_names_levels_and_refs() {
    let result = expect_result(map_win_launch_probe(
        &request(
            "w1-12",
            &["appcontainer", "job_objects", "junctions"],
            10_000,
            "1.0",
        ),
        &outcome(all_supported(), false),
    ));
    let names: Vec<&str> = result
        .capabilities
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["appcontainer", "job_objects", "junctions"]);
    assert!(result.capabilities.iter().all(|entry| entry.level
        == wefton_contracts::platform_records::EnforcementCapabilityLevel::Native));
    assert!(
        result
            .capabilities
            .iter()
            .all(|entry| !entry.evidence_ref.is_empty())
    );
}

/// A fake step that needs `needs` ms: it finishes when its budget allows, else it is cut off at
/// its budget like a real step that is still running.
fn timed_step(
    now: &std::cell::Cell<u64>,
    capability: WinLaunchCapability,
    needs: u64,
    per: u64,
) -> WinLaunchCheck {
    if needs <= per {
        now.set(now.get() + needs);
        WinLaunchCheck::supported(capability, "fake-evidence")
    } else {
        now.set(now.get() + per);
        WinLaunchCheck::missing(capability, REASON_DEADLINE, "fake-timeout")
    }
}

#[test]
fn w1_shared_deadline_never_runs_past_total() {
    use wefton_isolation_backends::win_probe_launch::run_win_launch_checks;
    let now = std::cell::Cell::new(0u64);
    let mut per_seen = Vec::new();
    let mut run = |capability: WinLaunchCapability, per: u64| {
        per_seen.push(per);
        let needs = if capability == AppContainer {
            1_000
        } else {
            60_000
        };
        timed_step(&now, capability, needs, per)
    };
    let outcome = run_win_launch_checks(5000, &|| now.get(), &mut run);
    assert!(now.get() <= 5000, "simulated time {}", now.get());
    assert_eq!(per_seen, vec![5000, 4000]);
    assert_eq!(outcome.checks.len(), 3);
    assert!(outcome.checks[0].supported);
    assert!(!outcome.checks[1].supported);
    assert_eq!(outcome.checks[1].reason, REASON_DEADLINE);
    assert_eq!(outcome.checks[2].reason, REASON_DEADLINE);
    assert_eq!(outcome.checks[2].evidence_ref, EVIDENCE_SKIPPED);
    assert!(outcome.timed_out);
    let mapped = expect_result(map_win_launch_probe(
        &request(
            "w1-20",
            &["appcontainer", "job_objects", "junctions"],
            5000,
            "1.0",
        ),
        &outcome,
    ));
    assert_eq!(mapped.status, BackendProbeStatus::Unconfirmed);
    assert!(fix_keys(&mapped).contains(&Junctions.remedy_key()));
    assert!(fix_keys(&mapped).contains(&"win_launch.remedy.deadline"));
}

#[test]
fn w1_shared_deadline_zero_total_skips_all() {
    use wefton_isolation_backends::win_probe_launch::run_win_launch_checks;
    let mut calls = 0u32;
    let mut run = |capability: WinLaunchCapability, _per: u64| {
        calls += 1;
        WinLaunchCheck::supported(capability, "fake-evidence")
    };
    let outcome = run_win_launch_checks(0, &|| 0, &mut run);
    assert_eq!(calls, 0);
    assert!(outcome.checks.iter().all(|check| !check.supported));
    assert!(
        outcome
            .checks
            .iter()
            .all(|check| check.reason == REASON_DEADLINE)
    );
    assert!(outcome.timed_out);
}

#[test]
fn w1_each_step_may_use_all_time_left() {
    use wefton_isolation_backends::win_probe_launch::run_win_launch_checks;
    let mut per_seen = Vec::new();
    let mut run = |capability: WinLaunchCapability, per: u64| {
        per_seen.push(per);
        WinLaunchCheck::supported(capability, "fake-evidence")
    };
    let outcome = run_win_launch_checks(10_000, &|| 0, &mut run);
    assert_eq!(per_seen, vec![10_000, 10_000, 10_000]);
    assert!(outcome.checks.iter().all(|check| check.supported));
    assert!(!outcome.timed_out);
}

/// A busy machine slows healthy steps down. A step slower than any fixed per-step slice must
/// still pass while the shared bound has time left (a 3 s or 6 s slice refused it).
#[test]
fn w1_slow_healthy_step_finishes_inside_the_shared_bound() {
    use wefton_isolation_backends::win_probe_launch::run_win_launch_checks;
    let now = std::cell::Cell::new(0u64);
    let mut per_seen = Vec::new();
    let mut run = |capability: WinLaunchCapability, per: u64| {
        per_seen.push(per);
        let needs = match capability {
            AppContainer => 200,
            JobObjects => 7_000,
            Junctions => 50,
        };
        timed_step(&now, capability, needs, per)
    };
    let outcome = run_win_launch_checks(10_000, &|| now.get(), &mut run);
    assert_eq!(per_seen, vec![10_000, 9_800, 2_800]);
    assert!(
        outcome.checks.iter().all(|check| check.supported),
        "{outcome:?}"
    );
    assert!(!outcome.timed_out);
    let mapped = expect_result(map_win_launch_probe(
        &request(
            "w1-21",
            &["appcontainer", "job_objects", "junctions"],
            10_000,
            "1.0",
        ),
        &outcome,
    ));
    assert_eq!(mapped.status, BackendProbeStatus::Supported);
}

/// A step that never finishes is still cut off at the bound, and the launch is refused with one
/// bilingual line that names that step (not the steps it left no time for).
#[test]
fn w1_hung_step_is_refused_with_one_bilingual_line_naming_it() {
    use wefton_isolation_backends::win_probe_launch::run_win_launch_checks;
    let now = std::cell::Cell::new(0u64);
    let mut run = |capability: WinLaunchCapability, per: u64| {
        let needs = if capability == JobObjects {
            u64::MAX
        } else {
            100
        };
        timed_step(&now, capability, needs, per)
    };
    let outcome = run_win_launch_checks(10_000, &|| now.get(), &mut run);
    assert!(now.get() <= 10_000, "simulated time {}", now.get());
    assert_eq!(outcome.checks[2].evidence_ref, EVIDENCE_SKIPPED);
    let mapped = expect_result(map_win_launch_probe(
        &request(
            "w1-22",
            &["appcontainer", "job_objects", "junctions"],
            10_000,
            "1.0",
        ),
        &outcome,
    ));
    assert_eq!(mapped.status, BackendProbeStatus::Unconfirmed);

    let error = launch_check_refusal(&mapped, 10_000, 10_000);
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(!error.message.contains('\n'), "{}", error.message);
    assert_eq!(
        error.message,
        "launch check step job_objects did not finish within 10 s; set \
         WEFTON_LAUNCH_CHECK_TIMEOUT_MS (milliseconds) to allow longer / 啟動檢查步驟 job_objects \
         未在 10 秒內完成；可設定 WEFTON_LAUNCH_CHECK_TIMEOUT_MS（毫秒）放寬上限"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "retained_backend_probe_unconfirmed".to_string()
        ))
    );
    assert_eq!(
        error.details.get("step"),
        Some(&JsonValue::String("job_objects".to_string()))
    );
    assert!(!error.message.contains("junctions"), "{}", error.message);

    // The launch's own deadline was shorter than the bound: the line says so, and does not
    // suggest a bound change that would not help.
    let short = launch_check_refusal(&mapped, 2_500, 10_000);
    assert_eq!(
        short.message,
        "launch check step job_objects did not finish within the 2.5 s left before the launch \
         deadline / 啟動檢查步驟 job_objects 未在啟動期限剩餘的 2.5 秒內完成"
    );
    let tiny = launch_check_refusal(&mapped, 40, 10_000);
    assert!(
        tiny.message.contains("40 ms") && tiny.message.contains("40 毫秒"),
        "{}",
        tiny.message
    );
}

#[test]
fn w1_missing_capability_refusal_keeps_its_fix_keys() {
    let mut checks = all_supported();
    checks[2] = WinLaunchCheck::missing(
        Junctions,
        Junctions.unavailable_reason(),
        "junction-create-failed",
    );
    let mapped = expect_result(map_win_launch_probe(
        &request("w1-23", &["junctions"], 10_000, "1.0"),
        &outcome(checks, false),
    ));
    let error = launch_check_refusal(&mapped, 10_000, 10_000);
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "retained backend windows-mxc probe Unsupported: win_launch.remedy.junctions"
    );
    assert_eq!(error.details.get("step"), None);
}
