use super::*;

#[test]
fn malformed_and_inconsistent_agent_evidence_is_named() {
    let mut fields = BTreeMap::new();
    let reason = |value: &JsonValue| {
        validate_agent_turn("a1", "t1", "m1", value)
            .unwrap_err()
            .details
            .get("reason")
            .cloned()
    };
    let named = |name: &str| Some(JsonValue::String(name.into()));
    assert_eq!(reason(&JsonValue::Null), named("turn_agent_record_invalid"));
    assert_eq!(
        reason(&JsonValue::Object(fields.clone())),
        named("turn_agent_identity_mismatch")
    );
    fields.insert("id".into(), JsonValue::String("a1".into()));
    assert_eq!(
        reason(&JsonValue::Object(fields.clone())),
        named("turn_project_missing")
    );
    fields.insert("projectId".into(), JsonValue::String("p1".into()));
    assert_eq!(
        reason(&JsonValue::Object(fields.clone())),
        named("turn_runtime_missing")
    );
    fields.insert(
        "runtimePluginId".into(),
        JsonValue::String("runtime.r".into()),
    );
    assert_eq!(
        reason(&JsonValue::Object(fields.clone())),
        named("turn_agent_current_unavailable")
    );
    fields.insert(
        "currentTurn".into(),
        JsonValue::Object(BTreeMap::from([
            ("turnId".into(), JsonValue::String("other".into())),
            ("messageId".into(), JsonValue::String("m1".into())),
        ])),
    );
    assert_eq!(
        reason(&JsonValue::Object(fields.clone())),
        named("turn_agent_current_mismatch")
    );
    fields.insert(
        "currentTurn".into(),
        JsonValue::Object(BTreeMap::from([
            ("turnId".into(), JsonValue::String("t1".into())),
            ("messageId".into(), JsonValue::String("m1".into())),
        ])),
    );
    let value = JsonValue::Object(fields);
    assert_eq!(
        validate_agent_turn("a1", "t1", "m1", &value),
        Ok(("p1", "runtime.r"))
    );
}
