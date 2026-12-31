use crate::harness::CaseOnPanic;
use crate::harness::intake::*;
use std::time::{Duration, UNIX_EPOCH};
use wefton_foundation::core_error::ErrorCode;

#[test]
fn ea_revoke_intake_core_store_error() {
    use wefton_service::intake_core::{IntakeCollection, revoke_intake};
    let (fake, core) = operation_fixture("APPROVED");
    fake.gate.0.lock().unwrap().3 = true;
    *fake.fail_get.lock().unwrap() = true;
    let result = revoke_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "human:A",
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(fake.stored.lock().unwrap().as_ref().unwrap().version, 1);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
}

#[test]
fn ea_revoke_intake_principal_empty() {
    use wefton_service::intake_core::{IntakeCollection, revoke_intake};
    let (fake, core) = operation_fixture("APPROVED");
    fake.gate.0.lock().unwrap().3 = true;

    let result = revoke_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "",
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(fake.stored.lock().unwrap().as_ref().unwrap().version, 1);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
}

#[test]
fn ea_revoke_intake_principal_unknown_agent() {
    use wefton_service::intake_core::{IntakeCollection, revoke_intake};
    let (fake, core) = operation_fixture("APPROVED");
    fake.gate.0.lock().unwrap().3 = true;

    let result = revoke_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "agent:other",
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(fake.stored.lock().unwrap().as_ref().unwrap().version, 1);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
}

#[test]
fn ea_revoke_intake_rationale_cases() {
    struct Case {
        name: &'static str,
        rationale: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "ea_revoke_intake_rationale_empty",
            rationale: "",
        },
        Case {
            name: "ea_revoke_intake_rationale_whitespace",
            rationale: "   ",
        },
        Case {
            name: "ea_revoke_intake_rationale_nonascii",
            rationale: "\u{96ea}",
        },
        Case {
            name: "ea_revoke_intake_rationale_ordinary",
            rationale: "reason",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        use wefton_service::intake_core::{IntakeCollection, revoke_intake};
        let (fake, core) = operation_fixture("APPROVED");
        fake.gate.0.lock().unwrap().3 = true;

        let result = revoke_intake(
            &core,
            IntakeCollection::Skills,
            "s1",
            "human:A",
            Some(case.rationale),
            UNIX_EPOCH + Duration::from_secs(1_000_000),
        );
        assert_eq!(
            result.unwrap().rationale.as_deref(),
            Some(case.rationale),
            "case {}",
            case.name
        );
        assert_eq!(fake.events.lock().unwrap().len(), 1, "case {}", case.name);
    }
}

#[test]
fn ea_revoke_intake_rationale_above() {
    use wefton_service::intake_core::{IntakeCollection, revoke_intake};
    let (fake, core) = operation_fixture("APPROVED");
    fake.gate.0.lock().unwrap().3 = true;
    let note = "x".repeat(2001);
    let result = revoke_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "human:A",
        Some(note.as_str()),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(fake.stored.lock().unwrap().as_ref().unwrap().version, 1);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
}
