#[path = "../../src/choice/manual_source.rs"]
mod manual_source;
#[path = "../../src/choice/manual_wire.rs"]
mod manual_wire;

use crate::u_n01_manual_choice_common::manual_fixture;

fn field<'a>(
    value: &'a wefton_foundation::core_error::JsonValue,
    key: &str,
) -> Option<&'a wefton_foundation::core_error::JsonValue> {
    match value {
        wefton_foundation::core_error::JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

#[test]
fn wire_body_empty_string() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.project_id.clear();
    let body = manual_wire::body(&choice);
    assert_eq!(
        body.as_ref().and_then(|v| field(v, "project_id")),
        Some(&wefton_foundation::core_error::JsonValue::String(
            String::new()
        ))
    );
}
#[test]
fn wire_body_empty_list() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.evidence_refs.clear();
    let body = manual_wire::body(&choice);
    assert_eq!(
        body.as_ref().and_then(|v| field(v, "evidence_refs")),
        Some(&wefton_foundation::core_error::JsonValue::Array(vec![]))
    );
}
#[test]
fn wire_body_whitespace() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.project_id = " ".into();
    let body = manual_wire::body(&choice);
    assert_eq!(
        body.as_ref().and_then(|v| field(v, "project_id")),
        Some(&wefton_foundation::core_error::JsonValue::String(
            " ".into()
        ))
    );
}
#[test]
fn wire_body_zero() {
    let Some((choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    let body = manual_wire::body(&choice);
    assert_eq!(
        body.as_ref().and_then(|v| field(v, "policy_revision")),
        Some(&wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(0)
        ))
    );
}
#[test]
fn wire_body_absent() {
    let Some((choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    let body = manual_wire::body(&choice);
    assert_eq!(
        body.as_ref().and_then(|v| field(v, "task_id")),
        Some(&wefton_foundation::core_error::JsonValue::Null)
    );
}
#[test]
fn wire_body_unicode() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.project_id = "é".into();
    let body = manual_wire::body(&choice);
    assert_eq!(
        body.as_ref().and_then(|v| field(v, "project_id")),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "é".into()
        ))
    );
}
#[test]
fn wire_body_duplicates() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.evidence_refs = vec!["a".into(), "a".into()];
    let body = manual_wire::body(&choice);
    assert_eq!(
        body.as_ref().and_then(|v| field(v, "evidence_refs")),
        Some(&wefton_foundation::core_error::JsonValue::Array(vec![
            wefton_foundation::core_error::JsonValue::String("a".into()),
            wefton_foundation::core_error::JsonValue::String("a".into())
        ]))
    );
}
#[test]
fn wire_body_negative_time() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.proposed_at = std::time::UNIX_EPOCH - std::time::Duration::from_secs(1);
    let body = manual_wire::body(&choice);
    assert_eq!(
        body.as_ref().and_then(|v| field(v, "proposed_at")),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "1969-12-31T23:59:59.000Z".into()
        ))
    );
}
#[test]
fn wire_body_unregistered_runtime() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.effective.runtime_key = "unknown".into();
    let body = manual_wire::body(&choice);
    assert_eq!(
        body.as_ref()
            .and_then(|v| field(v, "effective"))
            .and_then(|v| field(v, "runtime_key")),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "unknown".into()
        ))
    );
}
#[test]
fn wire_time_upper_before() {
    let value = std::time::UNIX_EPOCH + std::time::Duration::from_millis(253_402_300_799_998);
    assert_eq!(
        manual_wire::time(value).as_deref(),
        Some("9999-12-31T23:59:59.998Z")
    );
}
#[test]
fn wire_time_upper_at() {
    let value = std::time::UNIX_EPOCH + std::time::Duration::from_millis(253_402_300_799_999);
    assert_eq!(
        manual_wire::time(value).as_deref(),
        Some("9999-12-31T23:59:59.999Z")
    );
}
#[test]
fn wire_time_upper_after() {
    let value = std::time::UNIX_EPOCH + std::time::Duration::from_millis(253_402_300_800_000);
    assert_eq!(manual_wire::time(value), None);
}
#[test]
fn wire_time_zero() {
    assert_eq!(
        manual_wire::time(std::time::UNIX_EPOCH).as_deref(),
        Some("1970-01-01T00:00:00.000Z")
    );
}
#[test]
fn wire_time_negative() {
    assert_eq!(
        manual_wire::time(std::time::UNIX_EPOCH - std::time::Duration::from_secs(1)).as_deref(),
        Some("1969-12-31T23:59:59.000Z")
    );
}
#[test]
fn wire_source_absent() {
    assert_eq!(
        manual_source::tier(None),
        wefton_foundation::core_error::JsonValue::Null
    );
    assert_eq!(
        manual_source::task(None),
        wefton_foundation::core_error::JsonValue::Null
    );
}
#[test]
fn wire_body_upper_before() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.proposed_at =
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(253_402_300_799_998);
    assert!(
        matches!(manual_wire::body(&choice), Some(wefton_foundation::core_error::JsonValue::Object(fields)) if fields.get("proposed_at") == Some(&wefton_foundation::core_error::JsonValue::String("9999-12-31T23:59:59.998Z".into())))
    );
}
#[test]
fn wire_body_upper_at() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.proposed_at =
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(253_402_300_799_999);
    assert!(
        matches!(manual_wire::body(&choice), Some(wefton_foundation::core_error::JsonValue::Object(fields)) if fields.get("proposed_at") == Some(&wefton_foundation::core_error::JsonValue::String("9999-12-31T23:59:59.999Z".into())))
    );
}
#[test]
fn wire_body_upper_after() {
    let Some((mut choice, _, _)) = manual_fixture() else {
        panic!("fixture")
    };
    choice.proposed_at =
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(253_402_300_800_000);
    assert_eq!(manual_wire::body(&choice), None);
}
