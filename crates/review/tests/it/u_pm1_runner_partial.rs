use std::collections::BTreeMap;
use wefton_foundation::core_error::JsonValue;
use wefton_review::verify_checks::has_runner_checks;
use wefton_state_ports::store::StoredRecord;

#[test]
fn runner_checks_require_reported_state() {
    let policy = JsonValue::Object(BTreeMap::from([(
        "requiredChecks".into(),
        JsonValue::Array(vec![JsonValue::String("unit".into())]),
    )]));
    let mut task = StoredRecord {
        id: "T1".into(),
        version: 1,
        fields: BTreeMap::from([("state".into(), JsonValue::String("ASSIGNED".into()))]),
    };
    assert!(!has_runner_checks(&policy, &task));
    task.fields
        .insert("state".into(), JsonValue::String("REPORTED".into()));
    assert!(has_runner_checks(&policy, &task));
}
