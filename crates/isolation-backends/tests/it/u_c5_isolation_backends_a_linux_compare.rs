use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::platform::ResourceObservationStatus;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_isolation_backends::backend_registry::IsolationBackendKind;
use wefton_isolation_backends::linux_compare::{
    FixtureExecutionStatus, LinuxFixtureCase, compare_candidates, fixture_control_bound_ms,
    run_fixture, workload_window_ms,
};

fn deadline(remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-linux-compare-test".to_string(),
        phase: "fixture".to_string(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

#[test]
fn l_workload_window_60000ms() {
    assert_eq!(workload_window_ms(), 60_000);
}

#[test]
fn l_fixture_control_bound_10000ms() {
    assert_eq!(fixture_control_bound_ms(), 10_000);
}

#[test]
fn l_run_fixture_deadline_cases() {
    struct Case {
        name: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "l_run_fixture_bounded_by_deadline",
        },
        Case {
            name: "run_fixture_zero_remaining_is_deadline_error",
        },
    ];
    for case in CASES {
        match run_fixture(
            LinuxFixtureCase::Namespaces,
            IsolationBackendKind::Bubblewrap,
            &deadline(0),
        ) {
            Ok(_) => panic!(
                "case {}: an expired deadline must refuse the fixture run",
                case.name
            ),
            Err(error) => {
                assert_eq!(error.code, ErrorCode::IoError, "case {}", case.name);
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String("deadline".to_string())),
                    "case {}",
                    case.name,
                );
            }
        }
    }
}

#[test]
fn compare_candidates_empty_cases_returns_no_runs() {
    match compare_candidates(&[], &deadline(10_000)) {
        Ok(runs) => assert_eq!(runs.len(), 0),
        Err(error) => panic!("no cases with a live deadline is Ok, got {}", error.message),
    }
}

#[test]
fn compare_candidates_expired_deadline_is_refused() {
    match compare_candidates(&[], &deadline(0)) {
        Ok(_) => panic!("an expired deadline must refuse the comparison"),
        Err(error) => {
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("deadline".to_string()))
            );
        }
    }
}

#[test]
fn l_compare_bubblewrap_candidate_every_case() {
    let cases = [
        LinuxFixtureCase::Namespaces,
        LinuxFixtureCase::MissingComponent,
        LinuxFixtureCase::Network,
        LinuxFixtureCase::ReadOnly,
        LinuxFixtureCase::Environment,
        LinuxFixtureCase::ResourceCaps,
        LinuxFixtureCase::ProcessTree,
        LinuxFixtureCase::StateIsolation,
        LinuxFixtureCase::Resources,
        LinuxFixtureCase::Foreground,
    ];
    match compare_candidates(&cases, &deadline(10_000)) {
        Ok(runs) => {
            assert_eq!(runs.len(), 10);
            let mut counts = [[0usize; 1]; 10];
            for run in &runs {
                let ci = match &run.case {
                    LinuxFixtureCase::Namespaces => 0,
                    LinuxFixtureCase::MissingComponent => 1,
                    LinuxFixtureCase::Network => 2,
                    LinuxFixtureCase::ReadOnly => 3,
                    LinuxFixtureCase::Environment => 4,
                    LinuxFixtureCase::ResourceCaps => 5,
                    LinuxFixtureCase::ProcessTree => 6,
                    LinuxFixtureCase::StateIsolation => 7,
                    LinuxFixtureCase::Resources => 8,
                    LinuxFixtureCase::Foreground => 9,
                };
                let ki = match &run.candidate {
                    IsolationBackendKind::Bubblewrap => 0,
                    _ => panic!("only Bubblewrap may be compared"),
                };
                counts[ci][ki] += 1;
            }
            for row in counts {
                assert_eq!(row, [1]);
            }
        }
        Err(error) => panic!(
            "a live deadline must compare every case, got {}",
            error.message
        ),
    }
}

#[test]
fn l_unperformed_runs_not_measured() {
    let cases = [
        LinuxFixtureCase::Namespaces,
        LinuxFixtureCase::MissingComponent,
        LinuxFixtureCase::Network,
        LinuxFixtureCase::ReadOnly,
        LinuxFixtureCase::Environment,
        LinuxFixtureCase::ResourceCaps,
        LinuxFixtureCase::ProcessTree,
        LinuxFixtureCase::StateIsolation,
        LinuxFixtureCase::Resources,
        LinuxFixtureCase::Foreground,
    ];
    match compare_candidates(&cases, &deadline(10_000)) {
        Ok(runs) => {
            for run in &runs {
                match &run.execution_status {
                    FixtureExecutionStatus::Planned
                    | FixtureExecutionStatus::NotRun
                    | FixtureExecutionStatus::Unsupported => {
                        assert!(run.records.is_empty());
                        for record in &run.records {
                            assert!(matches!(
                                &record.status,
                                ResourceObservationStatus::NotMeasured
                            ));
                        }
                    }
                    FixtureExecutionStatus::Passed | FixtureExecutionStatus::Failed => {
                        panic!("Stage C never performs a fixture workload")
                    }
                }
            }
        }
        Err(error) => panic!(
            "a live deadline must compare every case, got {}",
            error.message
        ),
    }
}

#[test]
fn l_run_fixture_planned_without_workload() {
    match run_fixture(
        LinuxFixtureCase::Namespaces,
        IsolationBackendKind::Bubblewrap,
        &deadline(10_000),
    ) {
        Ok(run) => {
            assert!(matches!(&run.case, LinuxFixtureCase::Namespaces));
            assert!(matches!(&run.candidate, IsolationBackendKind::Bubblewrap));
            assert!(run.records.is_empty());
            assert!(matches!(
                &run.execution_status,
                FixtureExecutionStatus::Planned | FixtureExecutionStatus::Unsupported
            ));
        }
        Err(error) => panic!("a live deadline must return a run, got {}", error.message),
    }
}

#[test]
fn run_fixture_non_linux_candidate_is_refused() {
    match run_fixture(
        LinuxFixtureCase::Namespaces,
        IsolationBackendKind::ProcessContainer,
        &deadline(10_000),
    ) {
        Ok(_) => panic!("a non-Linux candidate is not a Linux fixture candidate"),
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("invalid_input".to_string()))
            );
        }
    }
}

#[test]
fn run_fixture_one_ms_above_bound() {
    match run_fixture(
        LinuxFixtureCase::Namespaces,
        IsolationBackendKind::Bubblewrap,
        &deadline(1),
    ) {
        Ok(run) => {
            assert!(run.records.is_empty());
            assert!(matches!(
                &run.execution_status,
                FixtureExecutionStatus::Planned | FixtureExecutionStatus::Unsupported
            ));
        }
        Err(error) => panic!(
            "remaining_ms 1 is above the bound and must return a run, got {}",
            error.message
        ),
    }
}

#[test]
fn compare_candidates_one_ms_above_bound() {
    match compare_candidates(&[], &deadline(1)) {
        Ok(runs) => assert_eq!(runs.len(), 0),
        Err(error) => panic!(
            "remaining_ms 1 is above the bound and must return no runs, got {}",
            error.message
        ),
    }
}

#[test]
fn compare_candidates_duplicate_cases_run_twice() {
    let cases = [LinuxFixtureCase::Namespaces, LinuxFixtureCase::Namespaces];
    match compare_candidates(&cases, &deadline(10_000)) {
        Ok(runs) => {
            assert_eq!(runs.len(), 2);
            for run in &runs {
                assert!(matches!(&run.case, LinuxFixtureCase::Namespaces));
            }
        }
        Err(error) => panic!(
            "each duplicate case runs once per candidate, got {}",
            error.message
        ),
    }
}
