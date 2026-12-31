use std::time::SystemTime;
use wefton_contracts::platform_policy_records::{ClockReconcileStatus, OperationClock};
use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
use wefton_execution_ports::clock::ClockPort;
use wefton_process::clock::{
    ClockSourcePair, NativeClock, PairedClockSample, elapsed_for_deadline_ms,
    reconcile_operation_clock,
};

fn operation_clock() -> OperationClock {
    OperationClock {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "user".into(),
            data_dir_identity: "data".into(),
            project_id: None,
        },
        reason_code: "clock_reconcile".into(),
        operation_id: "operation".into(),
        boot_identity: "boot".into(),
        owner_epoch: 1,
        started_utc: SystemTime::UNIX_EPOCH,
        remaining_ms: 100,
        elapsed_awake_ms: 10,
        elapsed_suspend_ms: 5,
        absolute_not_after_utc: None,
        phase: "run".into(),
        cancel_revision: 0,
        clock_evidence: ClockEvidence::VerifiedWithBaseline {
            boot_identity: "boot".into(),
            source: "LinuxBoottimeMonotonic".into(),
            sampled_utc: SystemTime::UNIX_EPOCH,
            awake_ms: 990,
            suspend_inclusive_ms: 1985,
        },
    }
}

fn sample() -> PairedClockSample {
    PairedClockSample {
        source: ClockSourcePair::LinuxBoottimeMonotonic,
        boot_identity: "boot".into(),
        awake_ms: 1000,
        suspend_inclusive_ms: 2000,
    }
}

#[test]
fn paired_elapsed_expires_after_missed_suspend() {
    let clock = operation_clock();
    let previous = sample();
    let current = PairedClockSample {
        awake_ms: 1020,
        suspend_inclusive_ms: 2150,
        ..previous.clone()
    };
    let result = reconcile_operation_clock(&clock, &previous, &current).unwrap();
    assert_eq!(result.status, ClockReconcileStatus::Expired);
    assert_eq!(result.remaining_ms, 0);
    assert_eq!(
        (result.elapsed_awake_ms, result.elapsed_suspend_ms),
        (30, 135)
    );
    assert_eq!(result.clock_evidence, clock.clock_evidence);
    assert_eq!(elapsed_for_deadline_ms(&clock), 15);
}

#[test]
fn mac_paired_samples_reconcile_suspend() {
    let mut clock = operation_clock();
    if let ClockEvidence::VerifiedWithBaseline { source, .. } = &mut clock.clock_evidence {
        *source = "MacContinuousAbsolute".into();
    }
    let previous = PairedClockSample {
        source: ClockSourcePair::MacContinuousAbsolute,
        ..sample()
    };
    let current = PairedClockSample {
        awake_ms: previous.awake_ms + 10,
        suspend_inclusive_ms: previous.suspend_inclusive_ms + 30,
        ..previous.clone()
    };
    let result = reconcile_operation_clock(&clock, &previous, &current).unwrap();
    assert_eq!(result.status, ClockReconcileStatus::WithinDeadline);
    assert_eq!(result.remaining_ms, 70);
    assert_eq!(result.elapsed_suspend_ms, 25);
}

#[test]
fn equal_samples_preserve_budget() {
    let clock = operation_clock();
    let previous = sample();
    let result = reconcile_operation_clock(&clock, &previous, &previous).unwrap();
    assert_eq!(result.status, ClockReconcileStatus::WithinDeadline);
    assert_eq!(result.remaining_ms, 100);
    assert_eq!(
        (result.elapsed_awake_ms, result.elapsed_suspend_ms),
        (10, 5)
    );
    assert_eq!(result.clock_evidence, clock.clock_evidence);
}

#[test]
fn ambiguous_samples_hold_budget() {
    let clock = operation_clock();
    let previous = sample();
    let mut reboot = previous.clone();
    reboot.boot_identity = "other".into();
    let mut regression = previous.clone();
    regression.awake_ms -= 1;
    let mut missing_suspend = previous.clone();
    missing_suspend.awake_ms += 1;
    for current in [reboot, regression, missing_suspend] {
        let error = reconcile_operation_clock(&clock, &previous, &current).unwrap_err();
        assert_eq!(error.message, "clock_unconfirmed");
    }
}

#[test]
fn persisted_baseline_survives_reopen_and_does_not_double_charge() {
    let mut clock = operation_clock();
    clock.remaining_ms = 1000;
    clock.elapsed_awake_ms = 0;
    clock.elapsed_suspend_ms = 0;
    clock.clock_evidence = ClockEvidence::VerifiedWithBaseline {
        boot_identity: "boot".into(),
        source: "LinuxBoottimeMonotonic".into(),
        sampled_utc: SystemTime::UNIX_EPOCH,
        awake_ms: 10000,
        suspend_inclusive_ms: 12000,
    };
    let previous = PairedClockSample {
        source: ClockSourcePair::LinuxBoottimeMonotonic,
        boot_identity: "boot".into(),
        awake_ms: 10000,
        suspend_inclusive_ms: 12000,
    };
    let next = PairedClockSample {
        awake_ms: 10070,
        suspend_inclusive_ms: 12100,
        ..previous.clone()
    };
    let result = reconcile_operation_clock(&clock, &previous, &next).unwrap();
    assert_eq!(result.remaining_ms, 900);
    assert_eq!(result.elapsed_awake_ms, 70);
    assert_eq!(result.elapsed_suspend_ms, 30);
    clock.remaining_ms = result.remaining_ms;
    clock.elapsed_awake_ms = result.elapsed_awake_ms;
    clock.elapsed_suspend_ms = result.elapsed_suspend_ms;
    clock.clock_evidence = result.clock_evidence;
    let later = PairedClockSample {
        awake_ms: 10100,
        suspend_inclusive_ms: 12150,
        ..next.clone()
    };
    let result = reconcile_operation_clock(&clock, &next, &later).unwrap();
    assert_eq!(result.remaining_ms, 850);
    assert_eq!(result.elapsed_awake_ms, 100);
    assert_eq!(result.elapsed_suspend_ms, 50);
    clock.remaining_ms = result.remaining_ms;
    clock.elapsed_awake_ms = result.elapsed_awake_ms;
    clock.elapsed_suspend_ms = result.elapsed_suspend_ms;
    clock.clock_evidence = result.clock_evidence;
    assert_eq!(
        reconcile_operation_clock(&clock, &later, &later)
            .unwrap()
            .remaining_ms,
        850
    );
    clock.clock_evidence = ClockEvidence::Verified;
    assert_eq!(
        reconcile_operation_clock(&clock, &later, &later)
            .unwrap_err()
            .message,
        "clock_unconfirmed"
    );
}

#[test]
fn wall_time_is_accessed_through_port() {
    let _: SystemTime = NativeClock.now();
}

#[cfg(target_os = "linux")]
#[test]
fn native_boot_evidence_contains_native_baseline() {
    let (boot, started, awake, suspend, evidence) =
        NativeClock.boot_clock_evidence("fresh-operation").unwrap();
    assert!(!boot.is_empty());
    assert_eq!(awake, 0);
    assert_eq!(suspend, 0);
    let ClockEvidence::VerifiedWithBaseline {
        boot_identity,
        source,
        sampled_utc,
        awake_ms,
        suspend_inclusive_ms,
    } = evidence
    else {
        panic!("missing baseline")
    };
    assert_eq!(boot_identity, boot);
    assert_eq!(source, "LinuxBoottimeMonotonic");
    assert_eq!(sampled_utc, started);
    assert!(suspend_inclusive_ms >= awake_ms);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_native_pair_is_monotonic() {
    use wefton_process::clock::read_paired_clock;

    let first = read_paired_clock().unwrap();
    let second = read_paired_clock().unwrap();
    assert!(!first.boot_identity.is_empty());
    assert_eq!(first.boot_identity, second.boot_identity);
    assert_eq!(first.source, ClockSourcePair::LinuxBoottimeMonotonic);
    assert_eq!(second.source, ClockSourcePair::LinuxBoottimeMonotonic);
    assert!(second.awake_ms >= first.awake_ms);
    assert!(second.suspend_inclusive_ms >= first.suspend_inclusive_ms);
}

#[cfg(target_os = "linux")]
#[test]
fn native_boot_mismatch_reports_typed_refusal() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_process::clock::read_paired_clock;

    let mut clock = operation_clock();
    let sample = read_paired_clock().unwrap();
    clock.boot_identity = format!("{}-mismatch", sample.boot_identity);
    let error = NativeClock.reconcile_clock(&clock).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "clock_unconfirmed");
    assert_eq!(
        error.details,
        [(
            "reason".into(),
            JsonValue::String("clock_unconfirmed".into())
        )]
        .into_iter()
        .collect()
    );
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
#[test]
fn unsupported_native_pair_reports_typed_refusal() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_process::clock::read_paired_clock;

    let error = read_paired_clock().unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "clock_unconfirmed");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("clock_unconfirmed".into()))
    );
}

#[cfg(target_os = "windows")]
#[test]
fn windows_native_pair_and_boot_identity_are_stable() {
    use wefton_process::clock::read_paired_clock;
    let first = read_paired_clock().unwrap();
    let second = read_paired_clock().unwrap();
    assert!(!first.boot_identity.is_empty());
    assert_eq!(first.boot_identity, second.boot_identity);
    assert_eq!(first.source, ClockSourcePair::WindowsInterruptTimes);
    assert!(second.awake_ms >= first.awake_ms);
    assert!(second.suspend_inclusive_ms >= first.suspend_inclusive_ms);
}
