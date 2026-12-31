//! ACCEPTANCE:

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_contracts::{
    platform_policy_records as policy, platform_records as records,
    platform_recovery_records as recovery,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

#[derive(Default)]
struct RefusingState(AtomicUsize);

impl StatePorts for RefusingState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn project_store(
        &self,
        _: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
}

#[derive(Default)]
struct QuietClock(AtomicUsize);

impl ClockPort for QuietClock {
    fn now(&self) -> std::time::SystemTime {
        self.0.fetch_add(1, Ordering::SeqCst);
        std::time::SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn reconcile_clock(
        &self,
        _: &policy::OperationClock,
    ) -> Result<policy::ClockReconcileResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected clock use")
    }
}

fn scope() -> records::PlatformScope {
    records::PlatformScope {
        os: "linux".to_string(),
        user_identity: "test-user".to_string(),
        data_dir_identity: "test-root".to_string(),
        project_id: Some("test-project".to_string()),
    }
}

fn ledger_fixture() -> (
    wefton_lifecycle::relaunch_ledger::RelaunchLedger,
    Arc<RefusingState>,
    Arc<QuietClock>,
) {
    let state = Arc::new(RefusingState::default());
    let clock = Arc::new(QuietClock::default());
    let ledger = wefton_lifecycle::relaunch_ledger::relaunch_ledger(state.clone(), clock.clone());
    (ledger, state, clock)
}

fn attempt_record(
    status: recovery::RelaunchAdmissionStatus,
    attempt_id: &str,
    boot_identity: &str,
    started_at_utc: std::time::SystemTime,
    scope: records::PlatformScope,
) -> recovery::RelaunchAttemptRecord {
    recovery::RelaunchAttemptRecord {
        interface_revision: "test-v1".into(),
        schema_version: 1,
        request_id: "test-request".into(),
        scope,
        reason_code: "test-relaunch".into(),
        attempt_id: attempt_id.into(),
        started_at_utc,
        boot_identity: boot_identity.into(),
        owner_epoch: 1,
        admission_status: status,
        ledger_revision: 1,
    }
}

fn default_attempt() -> recovery::RelaunchAttemptRecord {
    attempt_record(
        recovery::RelaunchAdmissionStatus::Unconfirmed,
        "test-attempt",
        "test-boot",
        std::time::UNIX_EPOCH,
        scope(),
    )
}

fn lifecycle_claim() -> wefton_contracts::platform_tree_records::LifecycleClaim {
    wefton_contracts::platform_tree_records::LifecycleClaim {
        interface_revision: "test-v1".into(),
        schema_version: 1,
        request_id: "test-request".into(),
        scope: scope(),
        reason_code: "test-claim".into(),
        data_dir_identity: "test-root".into(),
        owner_identity: "test-owner".into(),
        owner_epoch: 1,
        fencing_revision: 1,
        resource_identity: "test-resource".into(),
        claim_ref: "test-claim".into(),
    }
}

fn clock_result(
    status: policy::ClockReconcileStatus,
    evidence: records::ClockEvidence,
    remaining_ms: u64,
) -> policy::ClockReconcileResult {
    policy::ClockReconcileResult {
        interface_revision: "test-v1".into(),
        schema_version: 1,
        request_id: "test-request".into(),
        scope: scope(),
        reason_code: "test-clock".into(),
        status,
        remaining_ms,
        elapsed_awake_ms: 0,
        elapsed_suspend_ms: 0,
        clock_evidence: evidence,
        evidence_ref: None,
    }
}

#[test]
fn relaunch_attempts_refuses_missing_project_scope() {
    let (ledger, state, clock) = ledger_fixture();
    let mut missing = scope();
    missing.project_id = None;
    let error = wefton_lifecycle::relaunch_ledger::attempts(&ledger, &missing).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("relaunch_scope_invalid".into()))
    );
    assert_eq!(state.0.load(Ordering::SeqCst), 0);
    assert_eq!(clock.0.load(Ordering::SeqCst), 0);
}

#[test]
fn relaunch_admit_refuses_mismatched_claim() {
    let (ledger, state, clock) = ledger_fixture();
    let record = default_attempt();
    let mut claim = lifecycle_claim();
    claim.owner_epoch = 99;
    let error = wefton_lifecycle::relaunch_ledger::admit(&ledger, &record, &claim).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("relaunch_claim_mismatch".into()))
    );
    assert_eq!(state.0.load(Ordering::SeqCst), 0);
    assert_eq!(clock.0.load(Ordering::SeqCst), 0);
}

#[test]
fn relaunch_evaluate_admission_enforces_policy_and_clock_evidence() {
    use recovery::RelaunchAdmissionStatus as Status;
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::default_relaunch_policy(),
        wefton_lifecycle::relaunch_ledger::RelaunchPolicy {
            count: 3,
            window_ms: 600_000,
            spacing_ms: 10_000,
        }
    );
    let policy = wefton_lifecycle::relaunch_ledger::default_relaunch_policy();
    let candidate = default_attempt();
    let unconfirmed_clock = clock_result(
        policy::ClockReconcileStatus::ClockUnconfirmed,
        records::ClockEvidence::Unconfirmed,
        0,
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::evaluate_admission(
            &policy,
            &[],
            &candidate,
            &unconfirmed_clock
        ),
        Status::ClockUnconfirmed
    );
    let expired_clock = clock_result(
        policy::ClockReconcileStatus::Expired,
        records::ClockEvidence::Verified,
        0,
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::evaluate_admission(
            &policy,
            &[],
            &candidate,
            &expired_clock
        ),
        Status::Ineligible
    );
    let valid_clock = clock_result(
        policy::ClockReconcileStatus::WithinDeadline,
        records::ClockEvidence::Verified,
        1000,
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::evaluate_admission(
            &policy,
            &[],
            &candidate,
            &valid_clock
        ),
        Status::Admitted
    );
}

#[test]
fn relaunch_accounting_supported_exact() {
    use recovery::RelaunchAccounting as Accounting;
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("windows"),
        Accounting::Combined
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("linux"),
        Accounting::Combined
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("macos"),
        Accounting::Ledger
    );
}

#[test]
fn relaunch_accounting_unknown_is_ledger() {
    use recovery::RelaunchAccounting as Accounting;
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for(""),
        Accounting::Ledger
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("unknown"),
        Accounting::Ledger
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("freebsd"),
        Accounting::Ledger
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("   "),
        Accounting::Ledger
    );
}

#[test]
fn relaunch_accounting_does_not_normalize() {
    use recovery::RelaunchAccounting as Accounting;
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("Windows"),
        Accounting::Ledger
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("LINUX"),
        Accounting::Ledger
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for(" linux"),
        Accounting::Ledger
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("windows "),
        Accounting::Ledger
    );
    assert_eq!(
        wefton_lifecycle::relaunch_ledger::relaunch_accounting_for("MacOS"),
        Accounting::Ledger
    );
}
