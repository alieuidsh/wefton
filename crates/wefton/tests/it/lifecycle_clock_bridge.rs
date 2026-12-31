#[allow(dead_code)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle.rs"]
mod lifecycle_owner_fixture;
#[path = "../../../sessions/src/session_command/turn_context/clock_validation.rs"]
mod session_clock_validation;

#[test]
fn owner_clock_matches_session_contract_and_process_reconciliation() {
    use wefton_contracts::platform_records::ClockEvidence;
    use wefton_process::clock::{ClockSourcePair, PairedClockSample, reconcile_operation_clock};
    let (first, next) = lifecycle_owner_fixture::lifecycle_clock_bridge_fixture();
    session_clock_validation::validate_clock(&first, "p1").unwrap();
    session_clock_validation::validate_clock(&next, "p1").unwrap();
    let mut missing = first.clone();
    missing.clock_evidence = ClockEvidence::Verified;
    assert_eq!(
        session_clock_validation::validate_clock(&missing, "p1")
            .unwrap_err()
            .code,
        wefton_foundation::core_error::ErrorCode::IntegrityFailure
    );
    let ClockEvidence::VerifiedWithBaseline {
        boot_identity,
        source,
        sampled_utc,
        awake_ms,
        suspend_inclusive_ms,
    } = &first.clock_evidence
    else {
        panic!("missing baseline")
    };
    assert_eq!(boot_identity, &first.boot_identity);
    assert_eq!(source, "LinuxBoottimeMonotonic");
    assert_eq!(*sampled_utc, first.started_utc);
    assert_eq!(first.scope.project_id.as_deref(), Some("p1"));
    assert!(suspend_inclusive_ms >= awake_ms);
    let previous = PairedClockSample {
        source: ClockSourcePair::LinuxBoottimeMonotonic,
        boot_identity: boot_identity.clone(),
        awake_ms: *awake_ms,
        suspend_inclusive_ms: *suspend_inclusive_ms,
    };
    let current = PairedClockSample {
        awake_ms: previous.awake_ms + 20,
        suspend_inclusive_ms: previous.suspend_inclusive_ms + 50,
        ..previous.clone()
    };
    let reconciled = reconcile_operation_clock(&first, &previous, &current).unwrap();
    assert_eq!(reconciled.remaining_ms, next.remaining_ms);
    assert_eq!(reconciled.elapsed_awake_ms, next.elapsed_awake_ms);
    assert_eq!(reconciled.elapsed_suspend_ms, next.elapsed_suspend_ms);
    assert_eq!(reconciled.clock_evidence, next.clock_evidence);
}
