use std::collections::BTreeMap;
use std::time::UNIX_EPOCH;
use wefton_feature_ports::model_choice::Tier;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_model_rules::tier_registry::{
    RegistryConfidence, RegistryEntry, TierRegistry, load_registry, validate_registry,
};

fn row() -> RegistryEntry {
    RegistryEntry {
        runtime_key: "rt-a".into(),
        canonical_model_id: "model-a".into(),
        tier: Some(Tier::Top),
        source_ref: Some("e1".into()),
        basis: "source".into(),
        observed_at: Some(UNIX_EPOCH),
        revised_at: UNIX_EPOCH,
        rule: "exact".into(),
        version: "r1".into(),
        confidence: RegistryConfidence::Curated,
        reason: None,
    }
}
fn registry() -> TierRegistry {
    TierRegistry {
        version: 1,
        revision: "r1".into(),
        revised_at: UNIX_EPOCH,
        entries: vec![row()],
    }
}
fn value() -> serde_json::Value {
    serde_json::json!({"version":1,"revision":"r1","revised_at":"1970-01-01T00:00:00.000Z",
        "entries":[{"runtime_key":"rt-a","canonical_model_id":"model-a","tier":"top",
        "source_ref":"e1","basis":"source","observed_at":"1970-01-01T00:00:00.000Z",
        "revised_at":"1970-01-01T00:00:00.000Z","rule":"exact","version":"r1",
        "confidence":"curated","reason":null}]})
}
fn err(cause: &str, index: Option<u64>) -> WeftonError {
    let mut details = BTreeMap::from([
        (
            "reason".into(),
            JsonValue::String("registry_invalid".into()),
        ),
        ("cause".into(), JsonValue::String(cause.into())),
    ]);
    if let Some(index) = index {
        details.insert(
            "index".into(),
            JsonValue::Number(JsonNumber::Unsigned(index)),
        );
    }
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "model tier registry is invalid".into(),
        details,
    }
}
fn decode(value: &serde_json::Value) -> Result<TierRegistry, WeftonError> {
    load_registry(value.to_string().as_bytes())
}

#[test]
fn registry_valid_control() {
    assert!(
        decode(&value()) == Ok(registry()),
        "complete typed registry"
    );
}
#[test]
fn registry_empty_entries() {
    let mut value = value();
    value["entries"] = serde_json::json!([]);
    let mut expected = registry();
    expected.entries.clear();
    assert!(decode(&value) == Ok(expected), "empty registry");
}
#[test]
fn registry_not_utf8() {
    assert!(
        load_registry(&[255]) == Err(err("not_utf8", None)),
        "registry_not_utf8"
    );
}
#[test]
fn registry_load_bytes_cases() {
    for (name, input, kind, message) in [
        (
            "registry_not_json",
            b"{" as &[u8],
            "not_json",
            "registry_not_json",
        ),
        (
            "registry_non_object",
            b"[]" as &[u8],
            "shape",
            "registry_non_object",
        ),
        (
            "registry_empty_bytes",
            b"" as &[u8],
            "not_json",
            "empty bytes",
        ),
        (
            "registry_whitespace_bytes",
            b" " as &[u8],
            "not_json",
            "whitespace bytes",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            load_registry(input) == Err(err(kind, None)),
            "case {name}: {message}"
        );
    }
}

#[test]
fn registry_shape_unknown_key() {
    let mut value = value();
    value
        .as_object_mut()
        .unwrap()
        .insert("extra".into(), true.into());
    assert!(
        decode(&value) == Err(err("shape", None)),
        "registry_shape_unknown_key"
    );
}
#[test]
fn registry_shape_missing_key() {
    let mut value = value();
    value.as_object_mut().unwrap().remove("revision");
    assert!(
        decode(&value) == Err(err("shape", None)),
        "registry_shape_missing_key"
    );
}
#[test]
fn registry_shape_wrong_type() {
    let mut value = value();
    value["entries"] = serde_json::json!(true);
    assert!(
        decode(&value) == Err(err("shape", None)),
        "registry_shape_wrong_type"
    );
}
#[test]
fn registry_version_zero() {
    let mut value = value();
    value["version"] = serde_json::json!(0);
    assert!(
        decode(&value) == Err(err("version", None)),
        "registry_version_zero"
    );
}
#[test]
fn registry_version_two() {
    let mut value = value();
    value["version"] = serde_json::json!(2);
    assert!(
        decode(&value) == Err(err("version", None)),
        "registry_version_two"
    );
}
#[test]
fn registry_id_empty() {
    let mut value = value();
    value["revision"] = serde_json::json!("".to_owned());
    assert!(decode(&value) == Err(err("id", None)), "registry_id_empty");
}
#[test]
fn registry_id_too_long() {
    let mut value = value();
    value["revision"] = serde_json::json!("a".repeat(257));
    assert!(
        decode(&value) == Err(err("id", None)),
        "registry_id_too_long"
    );
}
#[test]
fn registry_time_seconds() {
    let mut value = value();
    value["revised_at"] = serde_json::json!("1970-01-01T00:00:00Z");
    assert!(
        decode(&value) == Err(err("time", None)),
        "registry_time_seconds"
    );
}
#[test]
fn registry_time_offset() {
    let mut value = value();
    value["revised_at"] = serde_json::json!("1970-01-01T00:00:00.000+00:00");
    assert!(
        decode(&value) == Err(err("time", None)),
        "registry_time_offset"
    );
}
#[test]
fn registry_tier_cases() {
    for (name, key, jv, kind) in [
        (
            "registry_tier_premium",
            "tier",
            serde_json::json!("premium"),
            "tier",
        ),
        (
            "registry_tier_high",
            "tier",
            serde_json::json!("high"),
            "tier",
        ),
        (
            "registry_confidence_declared",
            "confidence",
            serde_json::json!("declared"),
            "confidence",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut value = value();
        value["entries"][0][key] = jv;
        assert!(decode(&value) == Err(err(kind, Some(0))), "case {name}");
    }
}

#[test]
fn registry_duplicate_key() {
    let mut value = registry();
    value.entries.push(row());
    assert!(
        validate_registry(&value) == Err(err("duplicate_key", Some(1))),
        "registry_duplicate_key"
    );
}
#[test]
fn registry_tier_missing() {
    let mut value = registry();
    value.entries[0].tier = None;
    assert!(
        validate_registry(&value) == Err(err("classified_row", Some(0))),
        "registry_tier_missing"
    );
}
#[test]
fn registry_source_missing() {
    let mut value = registry();
    value.entries[0].source_ref = None;
    assert!(
        validate_registry(&value) == Err(err("classified_row", Some(0))),
        "registry_source_missing"
    );
}
#[test]
fn registry_observed_missing() {
    let mut value = registry();
    value.entries[0].observed_at = None;
    assert!(
        validate_registry(&value) == Err(err("classified_row", Some(0))),
        "registry_observed_missing"
    );
}
#[test]
fn registry_reason_present() {
    let mut value = registry();
    value.entries[0].reason = Some("reason".into());
    assert!(
        validate_registry(&value) == Err(err("classified_row", Some(0))),
        "registry_reason_present"
    );
}
#[test]
fn registry_basis_empty() {
    let mut value = registry();
    value.entries[0].basis.clear();
    assert!(
        validate_registry(&value) == Err(err("basis", Some(0))),
        "registry_basis_empty"
    );
}
#[test]
fn registry_source_invalid_cases() {
    for (name, url) in [
        ("registry_source_http", "http://x"),
        ("registry_source_ftp", "ftp://x"),
        ("registry_source_credentials", "https://user@host/x"),
        ("registry_source_no_host_query", "https://?"),
        ("registry_source_empty_authority", "https://"),
        ("registry_source_no_host_path", "https:///path"),
        ("registry_source_no_host_fragment", "https://#frag"),
        ("registry_source_empty_host_port", "https://:443/x"),
        ("registry_source_host_space", "https://exa mple.org/x"),
        (
            "registry_source_host_with_bracket_inside",
            "https://exa[mple.org/x",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut value = registry();
        value.entries[0].source_ref = Some(url.into());
        assert!(
            validate_registry(&value) == Err(err("source_ref", Some(0))),
            "case {name}"
        );
    }
}

#[test]
fn registry_three_rows() {
    let mut input = value();
    let mut working = input["entries"][0].clone();
    working["canonical_model_id"] = serde_json::json!("model-b");
    working["tier"] = serde_json::json!("working");
    let mut unknown = working.clone();
    unknown["canonical_model_id"] = serde_json::json!("model-u");
    unknown["tier"] = serde_json::Value::Null;
    unknown["source_ref"] = serde_json::Value::Null;
    unknown["observed_at"] = serde_json::Value::Null;
    unknown["confidence"] = serde_json::json!("unknown");
    unknown["reason"] = serde_json::json!("classification_evidence_missing");
    input["entries"]
        .as_array_mut()
        .unwrap()
        .extend([working, unknown]);
    let mut expected = registry();
    let mut working = row();
    working.canonical_model_id = "model-b".into();
    working.tier = Some(Tier::Working);
    let mut unknown = working.clone();
    unknown.canonical_model_id = "model-u".into();
    unknown.tier = None;
    unknown.source_ref = None;
    unknown.observed_at = None;
    unknown.confidence = RegistryConfidence::Unknown;
    unknown.reason = Some("classification_evidence_missing".into());
    expected.entries.extend([working, unknown]);
    assert!(decode(&input) == Ok(expected), "three complete typed rows");
}
fn unknown_registry() -> TierRegistry {
    let mut value = registry();
    let row = &mut value.entries[0];
    row.tier = None;
    row.source_ref = None;
    row.observed_at = None;
    row.confidence = RegistryConfidence::Unknown;
    row.reason = Some("classification_evidence_missing".into());
    value
}
#[test]
fn registry_unknown_rows() {
    assert!(
        validate_registry(&unknown_registry()) == Ok(()),
        "valid unknown"
    );
}
#[test]
fn registry_unknown_tier() {
    let mut value = unknown_registry();
    value.entries[0].tier = Some(Tier::Light);
    assert!(
        validate_registry(&value) == Err(err("unknown_row", Some(0))),
        "unknown row tier"
    );
}
#[test]
fn registry_unknown_source() {
    let mut value = unknown_registry();
    value.entries[0].source_ref = Some("e".into());
    assert!(
        validate_registry(&value) == Err(err("unknown_row", Some(0))),
        "unknown row source"
    );
}
#[test]
fn registry_unknown_observed() {
    let mut value = unknown_registry();
    value.entries[0].observed_at = Some(UNIX_EPOCH);
    assert!(
        validate_registry(&value) == Err(err("unknown_row", Some(0))),
        "unknown row observed"
    );
}
#[test]
fn registry_unknown_reason_missing() {
    let mut value = unknown_registry();
    value.entries[0].reason = None;
    assert!(
        validate_registry(&value) == Err(err("unknown_row", Some(0))),
        "unknown row reason_missing"
    );
}
#[test]
fn registry_unknown_reason_other() {
    let mut value = unknown_registry();
    value.entries[0].reason = Some("other".into());
    assert!(
        validate_registry(&value) == Err(err("unknown_row", Some(0))),
        "unknown row reason_other"
    );
}
#[test]
fn registry_distinct_keys() {
    let mut value = registry();
    for (runtime, model) in [
        ("rt-b", "model-a"),
        ("rt-a", "model-b"),
        ("RT-a", "model-a"),
        ("rt-a", "model.a"),
    ] {
        let mut other = row();
        other.runtime_key = runtime.into();
        other.canonical_model_id = model.into();
        value.entries.push(other);
    }
    assert!(validate_registry(&value) == Ok(()), "exact identity keys");
}
#[test]
fn registry_id_limit_control() {
    let mut value = value();
    let mut expected = registry();
    expected.revision = "a".repeat(256);
    value["revision"] = serde_json::json!(expected.revision);
    assert!(decode(&value) == Ok(expected), "256 byte id");
}
#[test]
fn registry_source_controls() {
    for source in ["https://host/x", "evidence-17"] {
        let mut value = registry();
        value.entries[0].source_ref = Some(source.into());
        assert!(
            validate_registry(&value) == Ok(()),
            "accepted evidence reference"
        );
    }
}

#[test]
fn registry_negative_version() {
    let mut value = value();
    value["version"] = serde_json::json!(-1);
    assert!(
        decode(&value) == Err(err("version", None)),
        "negative version"
    );
}

#[test]
fn registry_unicode_revision() {
    let mut value = value();
    value["revision"] = serde_json::json!("é");
    let mut expected = registry();
    expected.revision = "é".into();
    assert!(decode(&value) == Ok(expected), "unicode revision");
}

#[test]
fn registry_unknown_identity() {
    let mut value = value();
    value["entries"][0]["canonical_model_id"] = serde_json::json!("unknown");
    let mut expected = registry();
    expected.entries[0].canonical_model_id = "unknown".into();
    assert!(decode(&value) == Ok(expected), "opaque model id");
}

#[test]
fn registry_revision_255() {
    let mut value = value();
    let mut expected = registry();
    expected.revision = "a".repeat(255);
    value["revision"] = serde_json::json!(expected.revision);
    assert!(decode(&value) == Ok(expected), "255-byte revision");
}

#[test]
fn registry_typed_empty_entries() {
    let mut value = registry();
    value.entries.clear();
    assert!(validate_registry(&value) == Ok(()), "empty entries");
}

#[test]
fn registry_typed_empty_id() {
    let mut value = registry();
    value.entries[0].runtime_key.clear();
    assert!(
        validate_registry(&value) == Err(err("id", Some(0))),
        "empty id"
    );
}

#[test]
fn registry_typed_whitespace_id() {
    let mut value = registry();
    value.entries[0].runtime_key = " ".into();
    assert!(
        validate_registry(&value) == Err(err("id", Some(0))),
        "whitespace id"
    );
}

#[test]
fn registry_typed_zero_version() {
    let mut value = registry();
    value.version = 0;
    assert!(
        validate_registry(&value) == Err(err("version", None)),
        "zero version"
    );
}

#[test]
fn registry_typed_unknown_id() {
    let mut value = registry();
    value.entries[0].runtime_key = "unknown".into();
    assert!(validate_registry(&value) == Ok(()), "opaque runtime id");
}

#[test]
fn registry_typed_unicode_id() {
    let mut value = registry();
    value.entries[0].runtime_key = "é".into();
    assert!(validate_registry(&value) == Ok(()), "unicode id");
}

#[test]
fn registry_typed_id_255() {
    let mut value = registry();
    value.revision = "a".repeat(255);
    assert!(validate_registry(&value) == Ok(()), "255-byte id");
}

#[test]
fn registry_typed_id_256() {
    let mut value = registry();
    value.revision = "a".repeat(256);
    assert!(validate_registry(&value) == Ok(()), "256-byte id");
}

#[test]
fn registry_typed_id_257() {
    let mut value = registry();
    value.revision = "a".repeat(257);
    assert!(
        validate_registry(&value) == Err(err("id", None)),
        "257-byte id"
    );
}

#[test]
fn registry_load_duplicate() {
    let mut value = value();
    let row = value["entries"][0].clone();
    value["entries"].as_array_mut().unwrap().push(row);
    assert!(
        decode(&value) == Err(err("duplicate_key", Some(1))),
        "duplicate decoded key"
    );
}

#[test]
fn registry_validate_control() {
    assert!(validate_registry(&registry()) == Ok(()), "valid registry");
}

#[test]
fn registry_source_valid_cases() {
    for (name, url) in [
        ("registry_source_host_no_path", "https://example.org"),
        (
            "registry_source_host_port",
            "https://example.org:8443/a?b#c",
        ),
        ("registry_source_path_at", "https://example.org/a@b"),
        (
            "registry_source_percent_encoded_host",
            "https://%65xample.org",
        ),
        (
            "registry_source_non_ascii_host",
            "https://b\u{fc}cher.example/x",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut value = registry();
        value.entries[0].source_ref = Some(url.into());
        assert!(validate_registry(&value) == Ok(()), "case {name}");
    }
}

#[test]
fn registry_load_source_no_host_query() {
    let mut value = value();
    value["entries"][0]["source_ref"] = "https://?".into();
    assert!(
        decode(&value) == Err(err("source_ref", Some(0))),
        "registry_load_source_no_host_query"
    );
}

#[test]
fn registry_load_source_percent_encoded_host() {
    let mut value = value();
    value["entries"][0]["source_ref"] = "https://%65xample.org".into();
    let mut expected = registry();
    expected.entries[0].source_ref = Some("https://%65xample.org".into());
    assert!(
        decode(&value) == Ok(expected),
        "registry_load_source_percent_encoded_host"
    );
}
