use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_plugin_rules::manifest::{
    RoutingSourceKind, ShippedRoutingPrice, ShippedRoutingTable, ShippedRoutingTier,
    decode_shipped_model_routing,
};

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

fn obj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}

fn envelope(value: JsonValue) -> JsonValue {
    obj(vec![
        ("value", value),
        ("source_kind", text("shipped")),
        ("source_ref", text("https://evidence.example.test/release")),
        ("date", text("2026-11-14T00:00:00Z")),
        ("verified", JsonValue::Bool(true)),
    ])
}

fn row() -> JsonValue {
    obj(vec![
        ("runtime_key", text("r.rt")),
        ("canonical_model_id", text("m")),
        ("tier", envelope(text("mid"))),
        ("input_price", envelope(text("not applicable"))),
        ("output_price", envelope(text("not applicable"))),
    ])
}

fn manifest(rows: Vec<JsonValue>) -> JsonValue {
    obj(vec![
        ("kind", text("AgentRuntimePlugin")),
        ("metadata", obj(vec![("id", text("r.rt"))])),
        (
            "model_routing",
            obj(vec![
                ("version", JsonValue::Number(JsonNumber::Signed(1))),
                ("records", JsonValue::Array(rows)),
            ]),
        ),
    ])
}

fn fields(value: &mut JsonValue) -> &mut BTreeMap<String, JsonValue> {
    match value {
        JsonValue::Object(fields) => fields,
        _ => panic!("expected object fixture"),
    }
}

#[test]
fn fixture_record_preserves_all_fields() {
    let result = decode_shipped_model_routing(&manifest(vec![row()]));
    let ShippedRoutingTable::Records(records) = result else {
        panic!("expected records")
    };
    let [Ok(record)] = records.as_slice() else {
        panic!("expected one valid row")
    };
    assert_eq!(record.runtime_key, "r.rt");
    assert_eq!(record.canonical_model_id, "m");
    assert_eq!(record.tier.value, ShippedRoutingTier::Mid);
    assert_eq!(record.input_price.value, ShippedRoutingPrice::NotApplicable);
    assert_eq!(
        record.output_price.value,
        ShippedRoutingPrice::NotApplicable
    );
    assert_eq!(record.currency, None);
    assert_eq!(record.tier.source_kind, RoutingSourceKind::Shipped);
    assert_eq!(record.input_price.source_kind, RoutingSourceKind::Shipped);
    assert_eq!(record.output_price.source_kind, RoutingSourceKind::Shipped);
    assert_eq!(
        record.tier.source_ref,
        "https://evidence.example.test/release"
    );
    assert_eq!(
        record.input_price.source_ref,
        "https://evidence.example.test/release"
    );
    assert_eq!(
        record.output_price.source_ref,
        "https://evidence.example.test/release"
    );
    assert_eq!(record.tier.date, "2026-11-14T00:00:00Z");
    assert_eq!(record.input_price.date, "2026-11-14T00:00:00Z");
    assert_eq!(record.output_price.date, "2026-11-14T00:00:00Z");
    assert!(record.tier.verified && record.input_price.verified && record.output_price.verified);
}

#[test]
fn duplicate_prescan_overrides_malformed_envelope() {
    let mut malformed = row();
    fields(fields(&mut malformed).get_mut("tier").unwrap()).remove("date");
    let mut other = row();
    fields(&mut other).insert("canonical_model_id".into(), text("other"));
    let result = decode_shipped_model_routing(&manifest(vec![row(), malformed, other]));
    let ShippedRoutingTable::Records(records) = result else {
        panic!("expected records")
    };
    let [Err(first), Err(second), Ok(third)] = records.as_slice() else {
        panic!("expected duplicate errors and valid unrelated row")
    };
    assert_eq!(first, "duplicate_identity");
    assert_eq!(second, "duplicate_identity");
    assert_eq!(third.canonical_model_id, "other");
}

#[test]
fn envelope_unknown_key_precedes_missing_key() {
    let mut invalid = row();
    let tier = fields(fields(&mut invalid).get_mut("tier").unwrap());
    tier.remove("date");
    tier.insert("extra".into(), JsonValue::Bool(true));
    let result = decode_shipped_model_routing(&manifest(vec![invalid]));
    let ShippedRoutingTable::Records(records) = result else {
        panic!("expected records")
    };
    assert!(matches!(records.as_slice(), [Err(reason)] if reason == "unknown_envelope_key"));
}

fn single_record(value: JsonValue) -> Option<wefton_plugin_rules::manifest::ShippedRoutingRecord> {
    match decode_shipped_model_routing(&manifest(vec![value])) {
        ShippedRoutingTable::Records(mut records) if records.len() == 1 => records.pop()?.ok(),
        _ => None,
    }
}

fn closed_reason(reason: &str) -> bool {
    [
        "invalid_manifest_runtime",
        "invalid_table_shape",
        "unsupported_version",
        "invalid_records",
        "invalid_record_shape",
        "unknown_record_key",
        "invalid_identity",
        "duplicate_identity",
        "runtime_mismatch",
        "invalid_envelope_shape",
        "unknown_envelope_key",
        "invalid_tier",
        "invalid_price",
        "invalid_source_kind",
        "invalid_source_ref",
        "invalid_date",
        "invalid_verified",
        "invalid_currency",
    ]
    .contains(&reason)
}

fn row_error(value: JsonValue, expected: &str) -> bool {
    matches!(decode_shipped_model_routing(&manifest(vec![value])),
        ShippedRoutingTable::Records(records)
            if matches!(records.as_slice(), [Err(reason)]
                if reason == expected && closed_reason(reason)))
}

fn table_error(value: JsonValue, expected: &str) -> bool {
    matches!(decode_shipped_model_routing(&value),
        ShippedRoutingTable::Invalid { reason } if reason == expected && closed_reason(&reason))
}

fn table_mut(manifest: &mut JsonValue) -> &mut BTreeMap<String, JsonValue> {
    fields(fields(manifest).get_mut("model_routing").unwrap())
}

fn env_mut<'a>(record: &'a mut JsonValue, name: &str) -> &'a mut BTreeMap<String, JsonValue> {
    fields(fields(record).get_mut(name).unwrap())
}

#[test]
fn table_absence_and_empty_records() {
    let mut missing = manifest(vec![row()]);
    fields(&mut missing).remove("model_routing");
    assert!(matches!(
        decode_shipped_model_routing(&missing),
        ShippedRoutingTable::Missing
    ));
    fields(&mut missing).remove("metadata");
    assert!(matches!(
        decode_shipped_model_routing(&missing),
        ShippedRoutingTable::Missing
    ));
    assert!(matches!(decode_shipped_model_routing(&manifest(vec![])),
        ShippedRoutingTable::Records(records) if records.is_empty()));
    let mut unsigned = manifest(vec![row()]);
    table_mut(&mut unsigned).insert("version".into(), JsonValue::Number(JsonNumber::Unsigned(1)));
    assert!(matches!(decode_shipped_model_routing(&unsigned),
        ShippedRoutingTable::Records(records) if matches!(records.as_slice(), [Ok(record)]
            if record.canonical_model_id == "m")));
}

#[test]
fn table_shape_rejections() {
    for bad in [
        JsonValue::Null,
        JsonValue::Array(vec![]),
        text("bad"),
        obj(vec![]),
        obj(vec![
            ("version", JsonValue::Number(JsonNumber::Signed(1))),
            ("records", JsonValue::Array(vec![])),
            ("extra", JsonValue::Bool(true)),
        ]),
        obj(vec![("version", JsonValue::Number(JsonNumber::Signed(1)))]),
    ] {
        let mut input = manifest(vec![row()]);
        fields(&mut input).insert("model_routing".into(), bad);
        assert!(table_error(input, "invalid_table_shape"));
    }
}

#[test]
fn table_version_rejections() {
    for bad in [
        JsonValue::Number(JsonNumber::Signed(2)),
        JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
        JsonValue::Number(JsonNumber::Float(1.0)),
        text("1"),
        JsonValue::Null,
        JsonValue::Bool(true),
    ] {
        let mut input = manifest(vec![row()]);
        table_mut(&mut input).insert("version".into(), bad);
        assert!(table_error(input, "unsupported_version"));
    }
}

#[test]
fn table_records_type_rejections() {
    for bad in [JsonValue::Null, obj(vec![])] {
        let mut input = manifest(vec![row()]);
        table_mut(&mut input).insert("records".into(), bad);
        assert!(table_error(input, "invalid_records"));
    }
}

#[test]
fn manifest_runtime_rejections() {
    let mut missing = manifest(vec![row()]);
    fields(fields(&mut missing).get_mut("metadata").unwrap()).remove("id");
    assert!(table_error(missing, "invalid_manifest_runtime"));
    let mut bad_id = manifest(vec![row()]);
    fields(fields(&mut bad_id).get_mut("metadata").unwrap()).insert("id".into(), text("r/rt"));
    assert!(table_error(bad_id, "invalid_manifest_runtime"));
}

#[test]
fn manifest_kind_rejection() {
    let mut bad_kind = manifest(vec![row()]);
    fields(&mut bad_kind).insert("kind".into(), text("ToolPlugin"));
    assert!(table_error(bad_kind, "invalid_manifest_runtime"));
}

#[test]
fn records_preserve_slots() {
    let mut other = row();
    fields(&mut other).insert("canonical_model_id".into(), text("other"));
    let result = decode_shipped_model_routing(&manifest(vec![row(), JsonValue::Null, other]));
    assert!(matches!(result, ShippedRoutingTable::Records(records)
        if matches!(records.as_slice(), [Ok(a), Err(reason), Ok(b)]
            if a.canonical_model_id == "m" && reason == "invalid_record_shape"
                && b.canonical_model_id == "other")));
}

#[test]
fn duplicate_valid_rows() {
    let mut other = row();
    fields(&mut other).insert("canonical_model_id".into(), text("other"));
    let result = decode_shipped_model_routing(&manifest(vec![row(), row(), other]));
    assert!(matches!(result, ShippedRoutingTable::Records(records)
        if matches!(records.as_slice(), [Err(a), Err(b), Ok(c)]
            if a == "duplicate_identity" && b == "duplicate_identity"
                && c.canonical_model_id == "other")));
}

#[test]
fn record_shape_and_identity_rejections() {
    let mut value = row();
    fields(&mut value).insert("extra".into(), JsonValue::Bool(true));
    assert!(row_error(value, "unknown_record_key"));
    let mut value = row();
    fields(&mut value).remove("tier");
    assert!(row_error(value, "invalid_record_shape"));
    let mut value = row();
    fields(&mut value).insert("runtime_key".into(), text("s.rt"));
    assert!(row_error(value, "runtime_mismatch"));
    for bad in ["", " m ", "m\n", "\t", "é "] {
        let mut value = row();
        fields(&mut value).insert("canonical_model_id".into(), text(bad));
        assert!(row_error(value, "invalid_identity"));
    }
    let mut value = row();
    fields(&mut value).insert("runtime_key".into(), text("r/rt"));
    assert!(row_error(value, "invalid_identity"));
}

#[test]
fn model_slash_is_preserved() {
    let mut value = row();
    fields(&mut value).insert("canonical_model_id".into(), text("family/m"));
    assert!(matches!(single_record(value),
        Some(record) if record.canonical_model_id == "family/m"));
}

#[test]
fn envelope_shape_rejections() {
    let mut value = row();
    env_mut(&mut value, "tier").insert("extra".into(), JsonValue::Bool(true));
    assert!(row_error(value, "unknown_envelope_key"));
    let mut value = row();
    env_mut(&mut value, "tier").remove("date");
    assert!(row_error(value, "invalid_envelope_shape"));
    let mut value = row();
    fields(&mut value).insert("tier".into(), JsonValue::Null);
    assert!(row_error(value, "invalid_envelope_shape"));
}

#[test]
fn tier_values_are_mapped() {
    for (input, expected) in [
        ("top", ShippedRoutingTier::Top),
        ("high", ShippedRoutingTier::High),
        ("mid", ShippedRoutingTier::Mid),
        ("low", ShippedRoutingTier::Low),
    ] {
        let mut value = row();
        env_mut(&mut value, "tier").insert("value".into(), text(input));
        assert!(matches!(single_record(value), Some(record) if record.tier.value == expected));
    }
}

#[test]
fn tier_invalid_values() {
    for bad in [
        text("working"),
        JsonValue::Null,
        JsonValue::Number(JsonNumber::Signed(2)),
    ] {
        let mut value = row();
        env_mut(&mut value, "tier").insert("value".into(), bad);
        assert!(row_error(value, "invalid_tier"));
    }
}

#[test]
fn source_kinds_are_shipped_only() {
    for name in ["tier", "input_price", "output_price"] {
        for bad in [
            text("researched"),
            text("ledger"),
            text("human"),
            text("unknown"),
            JsonValue::Null,
        ] {
            let mut value = row();
            env_mut(&mut value, name).insert("source_kind".into(), bad);
            assert!(row_error(value, "invalid_source_kind"));
        }
    }
}

#[test]
fn verified_false_is_preserved() {
    for name in ["tier", "input_price", "output_price"] {
        let mut value = row();
        env_mut(&mut value, name).insert("verified".into(), JsonValue::Bool(false));
        let record = single_record(value).unwrap();
        let verified = match name {
            "tier" => record.tier.verified,
            "input_price" => record.input_price.verified,
            _ => record.output_price.verified,
        };
        assert!(!verified);
    }
}

#[test]
fn verified_string_is_rejected() {
    let mut value = row();
    env_mut(&mut value, "tier").insert("verified".into(), text("true"));
    assert!(row_error(value, "invalid_verified"));
}

#[test]
fn numeric_prices_preserve_variants() {
    for number in [
        JsonNumber::Signed(0),
        JsonNumber::Unsigned(2),
        JsonNumber::Float(1.25),
        JsonNumber::Unsigned(u64::MAX),
    ] {
        let mut value = row();
        fields(&mut value).insert("currency".into(), text("USD"));
        env_mut(&mut value, "input_price").insert("value".into(), JsonValue::Number(number));
        let record = single_record(value).unwrap();
        assert!(match (number, record.input_price.value) {
            (JsonNumber::Signed(expected), ShippedRoutingPrice::Amount(JsonNumber::Signed(n))) => {
                n == expected && n >= 0
            }
            (
                JsonNumber::Unsigned(expected),
                ShippedRoutingPrice::Amount(JsonNumber::Unsigned(n)),
            ) => n == expected,
            (JsonNumber::Float(_), ShippedRoutingPrice::Amount(JsonNumber::Float(n))) => {
                n.is_finite() && n >= 0.0
            }
            _ => false,
        });
        assert_eq!(record.currency.as_deref(), Some("USD"));
    }
}

#[test]
fn invalid_prices_are_rejected() {
    for bad in [
        JsonValue::Number(JsonNumber::Signed(-1)),
        JsonValue::Number(JsonNumber::Float(-0.5)),
        JsonValue::Number(JsonNumber::Float(f64::NAN)),
        JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
        JsonValue::Bool(true),
        JsonValue::Null,
        text("1.25"),
        text("Not Applicable"),
    ] {
        let mut value = row();
        env_mut(&mut value, "input_price").insert("value".into(), bad);
        assert!(row_error(value, "invalid_price"));
    }
}

#[test]
fn currency_is_preserved_when_optional() {
    let mut value = row();
    fields(&mut value).insert("currency".into(), text("USD"));
    assert!(
        matches!(single_record(value), Some(record) if record.currency.as_deref() == Some("USD")
        && record.input_price.value == ShippedRoutingPrice::NotApplicable
        && record.output_price.value == ShippedRoutingPrice::NotApplicable)
    );
}

#[test]
fn invalid_currency_rejected_for_either_price() {
    for name in ["input_price", "output_price"] {
        for bad in [
            None,
            Some(JsonValue::Null),
            Some(text("usd")),
            Some(text("US")),
        ] {
            let mut value = row();
            env_mut(&mut value, name)
                .insert("value".into(), JsonValue::Number(JsonNumber::Signed(0)));
            if let Some(bad) = bad {
                fields(&mut value).insert("currency".into(), bad);
            }
            assert!(row_error(value, "invalid_currency"));
        }
    }
    let mut value = row();
    fields(&mut value).insert("currency".into(), text("usd"));
    assert!(row_error(value, "invalid_currency"));
}

#[test]
fn valid_dates_preserved() {
    for date in [
        "2024-02-29T01:02:03Z",
        "2026-11-14T00:00:00.123456789Z",
        "2026-11-14T01:02:03+01:30",
        "2026-11-14T01:02:03-00:00",
        "0000-01-01T00:00:00Z",
        "9999-12-31T23:59:59Z",
        "2000-02-29T00:00:00Z",
        "2026-11-14T00:00:00+23:59",
    ] {
        let mut value = row();
        env_mut(&mut value, "tier").insert("date".into(), text(date));
        assert!(matches!(single_record(value), Some(record) if record.tier.date == date));
    }
}

#[test]
fn invalid_dates_rejected() {
    for date in [
        "2025-02-29T00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-11-14T24:00:00Z",
        "2026-11-14T00:00:60Z",
        "2026-11-14T00:00:00.Z",
        "2026-11-14T00:00:00+24:00",
        "2026-11-14",
        "2026-11-14t00:00:00Z",
        "2026-11-14T00:00:00z",
        "2026-11-14T00:00:00",
        "1900-02-29T00:00:00Z",
        "10000-01-01T00:00:00Z",
    ] {
        let mut value = row();
        env_mut(&mut value, "tier").insert("date".into(), text(date));
        assert!(row_error(value, "invalid_date"), "{date}");
    }
}

#[test]
fn valid_urls_and_ports_preserved() {
    for url in [
        "https://evidence.example.test/release",
        "https://evidence.example.test:1/release",
        "https://evidence.example.test:65535/release",
        "https://example.test/%20?q=a#b",
        "https://example.test./release",
    ] {
        let mut value = row();
        env_mut(&mut value, "tier").insert("source_ref".into(), text(url));
        assert!(matches!(single_record(value), Some(record) if record.tier.source_ref == url));
    }
}

#[test]
fn invalid_urls_rejected() {
    for url in [
        "http://evidence.example.test/release",
        "release:1",
        "https://user:pass@evidence.example.test/release",
        "https:///release",
        "https://example.test/\n",
        "https://example.test:0/",
        "https://example.test:65536/",
        "https://example.test:18446744073709551615/",
        "https://example.test/%xz",
        "https://example.test/a\\b",
        "https://example.test/a b",
    ] {
        let mut value = row();
        env_mut(&mut value, "tier").insert("source_ref".into(), text(url));
        assert!(row_error(value, "invalid_source_ref"), "{url}");
    }
}

#[test]
fn record_unknown_key_precedes_bad_identity() {
    let mut value = row();
    fields(&mut value).insert("extra".into(), JsonValue::Bool(true));
    fields(&mut value).insert("canonical_model_id".into(), text(""));
    assert!(row_error(value, "unknown_record_key"));
}

#[test]
fn invalid_tier_precedes_source_kind() {
    let mut value = row();
    env_mut(&mut value, "tier").insert("value".into(), text("working"));
    env_mut(&mut value, "tier").insert("source_kind".into(), text("human"));
    assert!(row_error(value, "invalid_tier"));
}

#[test]
fn large_array_preserves_all_slots() {
    let result = decode_shipped_model_routing(&manifest(vec![JsonValue::Null; 20_000]));
    assert!(matches!(result, ShippedRoutingTable::Records(records)
        if records.len() == 20_000 && records.iter().all(|r|
            matches!(r, Err(reason) if reason == "invalid_record_shape"))));
}

#[test]
fn deep_unknown_value_is_not_traversed() {
    let mut deep = JsonValue::Null;
    for _ in 0..512 {
        deep = JsonValue::Array(vec![deep]);
    }
    let mut value = row();
    fields(&mut value).insert("extra".into(), deep);
    assert!(row_error(value, "unknown_record_key"));
}

#[test]
fn non_object_manifest_is_invalid() {
    assert!(table_error(JsonValue::Null, "invalid_manifest_runtime"));
}

#[test]
fn observed_reasons_are_closed() {
    let closed = [
        "invalid_manifest_runtime",
        "invalid_table_shape",
        "unsupported_version",
        "invalid_records",
        "invalid_record_shape",
        "unknown_record_key",
        "invalid_identity",
        "duplicate_identity",
        "runtime_mismatch",
        "invalid_envelope_shape",
        "unknown_envelope_key",
        "invalid_tier",
        "invalid_price",
        "invalid_source_kind",
        "invalid_source_ref",
        "invalid_date",
        "invalid_verified",
        "invalid_currency",
    ];
    let mut samples = vec![JsonValue::Null];
    let mut bad = row();
    fields(&mut bad).insert("extra".into(), JsonValue::Bool(true));
    samples.push(bad);
    let mut bad = row();
    env_mut(&mut bad, "tier").insert("value".into(), text("bad"));
    samples.push(bad);
    for value in samples {
        let result = decode_shipped_model_routing(&manifest(vec![value]));
        assert!(matches!(result, ShippedRoutingTable::Records(records)
            if matches!(records.as_slice(), [Err(reason)] if closed.contains(&reason.as_str()))));
    }
    assert!(matches!(decode_shipped_model_routing(&JsonValue::Null),
        ShippedRoutingTable::Invalid { reason } if closed.contains(&reason.as_str())));
}

#[test]
fn empty_string_manifest_is_invalid() {
    assert!(table_error(text(""), "invalid_manifest_runtime"));
}

#[test]
fn empty_array_manifest_is_invalid() {
    assert!(table_error(
        JsonValue::Array(vec![]),
        "invalid_manifest_runtime"
    ));
}

#[test]
fn whitespace_manifest_is_invalid() {
    assert!(table_error(text("   "), "invalid_manifest_runtime"));
}

#[test]
fn zero_manifest_is_invalid() {
    assert!(table_error(
        JsonValue::Number(JsonNumber::Signed(0)),
        "invalid_manifest_runtime"
    ));
}

#[test]
fn negative_manifest_is_invalid() {
    assert!(table_error(
        JsonValue::Number(JsonNumber::Signed(-1)),
        "invalid_manifest_runtime"
    ));
}

#[test]
fn boolean_manifest_is_invalid() {
    assert!(table_error(
        JsonValue::Bool(true),
        "invalid_manifest_runtime"
    ));
}

#[test]
fn non_ascii_model_identity_is_preserved() {
    let mut value = row();
    fields(&mut value).insert("canonical_model_id".into(), text("模型"));
    assert!(matches!(single_record(value), Some(record) if record.canonical_model_id == "模型"));
}

#[test]
fn currency_controls_for_both_prices() {
    for name in ["input_price", "output_price"] {
        let mut value = row();
        env_mut(&mut value, name).insert("value".into(), JsonValue::Number(JsonNumber::Signed(0)));
        fields(&mut value).insert("currency".into(), text("USD"));
        let record = single_record(value).unwrap();
        let price = if name == "input_price" {
            record.input_price.value
        } else {
            record.output_price.value
        };
        assert!(matches!(
            price,
            ShippedRoutingPrice::Amount(JsonNumber::Signed(0))
        ));
        assert_eq!(record.currency.as_deref(), Some("USD"));
    }
    let mut value = row();
    fields(&mut value).insert("currency".into(), text("USD"));
    assert!(matches!(single_record(value), Some(record)
        if record.currency.as_deref() == Some("USD")
            && matches!(record.input_price.value, ShippedRoutingPrice::NotApplicable)
            && matches!(record.output_price.value, ShippedRoutingPrice::NotApplicable)));
}

#[test]
fn huge_date_components_follow_profile() {
    let mut invalid = row();
    let year = "9".repeat(40);
    env_mut(&mut invalid, "tier").insert("date".into(), text(&format!("{year}-01-01T00:00:00Z")));
    assert!(row_error(invalid, "invalid_date"));

    let date = format!("2026-11-14T00:00:00.{}Z", "9".repeat(20_000));
    let mut valid = row();
    env_mut(&mut valid, "tier").insert("date".into(), text(&date));
    assert!(matches!(single_record(valid), Some(record) if record.tier.date == date));
}
