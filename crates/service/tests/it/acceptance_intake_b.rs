use crate::harness::intake::*;
use std::time::{Duration, UNIX_EPOCH};
use wefton_feature_ports::intake::IntakeState;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

#[test]
fn decide_unknown_record_returns_not_found() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    let (_, core) = operation_fixture("PENDING");
    let result = decide_intake(
        &core,
        IntakeCollection::Skills,
        "missing",
        "human:A",
        IntakeState::Approved,
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::NotFound);
}

#[test]
fn revoke_unknown_record_returns_not_found() {
    use wefton_service::intake_core::{IntakeCollection, revoke_intake};
    let (_, core) = operation_fixture("APPROVED");
    let result = revoke_intake(
        &core,
        IntakeCollection::Skills,
        "missing",
        "human:A",
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::NotFound);
}

#[test]
fn ea_decide_intake_core_store_error() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    let (fake, core) = operation_fixture("PENDING");
    fake.gate.0.lock().unwrap().3 = true;
    *fake.fail_get.lock().unwrap() = true;
    let result = decide_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "human:A",
        IntakeState::Approved,
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(fake.stored.lock().unwrap().as_ref().unwrap().version, 1);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
}

#[test]
fn ea_decide_intake_principal_empty() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    let (fake, core) = operation_fixture("PENDING");
    fake.gate.0.lock().unwrap().3 = true;

    let result = decide_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "",
        IntakeState::Approved,
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(fake.stored.lock().unwrap().as_ref().unwrap().version, 1);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
}

#[test]
fn ea_decide_intake_principal_unknown_agent() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    let (fake, core) = operation_fixture("PENDING");
    fake.gate.0.lock().unwrap().3 = true;

    let result = decide_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "agent:other",
        IntakeState::Approved,
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1_000_000),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(fake.stored.lock().unwrap().as_ref().unwrap().version, 1);
    assert_eq!(fake.events.lock().unwrap().len(), 0);
}

#[test]
fn ea_decide_intake_now_at() {
    use wefton_service::intake_core::{IntakeCollection, decide_intake};
    let (fake, core) = operation_fixture("PENDING");
    fake.gate.0.lock().unwrap().3 = true;

    let result = decide_intake(
        &core,
        IntakeCollection::Skills,
        "s1",
        "human:A",
        IntakeState::Approved,
        Some("reason"),
        UNIX_EPOCH + Duration::from_secs(1000100),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidTransition);
    assert_eq!(
        fake.stored
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .fields
            .get("decision"),
        Some(&JsonValue::String("EXPIRED".into()))
    );
    assert_eq!(fake.events.lock().unwrap().len(), 1);
}
