use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_plugin_rules::manifest::{
    ManifestFormat, RuntimeRegistry, load_embedded_runtime_registry, parse_manifest_text,
};

const R: &str = r#"{"runtimes":[]}"#;
const M: &str = concat!(
    r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadat"#,
    r#"a":{"id":"plugin-a.runtime-a"},"spec":{}}]}"#,
);

fn accepts(text: &str, expected: &str) -> bool {
    let Ok(got) = RuntimeRegistry::from_json_text(text) else {
        return false;
    };
    let Ok(JsonValue::Object(mut expected)) = parse_manifest_text(expected, ManifestFormat::Json)
    else {
        return false;
    };
    let Some(JsonValue::Array(want)) = expected.remove("runtimes") else {
        return false;
    };
    got.runtimes == want
}

fn negative_zero(text: &str) -> bool {
    let Ok(registry) = RuntimeRegistry::from_json_text(text) else {
        return false;
    };
    let Some(JsonValue::Object(row)) = registry.runtimes.first() else {
        return false;
    };
    let Some(JsonValue::Object(spec)) = row.get("spec") else {
        return false;
    };
    matches!(
        spec.get("a"),
        Some(JsonValue::Number(JsonNumber::Float(n))) if *n == 0.0 && n.is_sign_negative()
    ) && matches!(
        spec.get("b"),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n == i64::MAX as u64
    ) && matches!(
        spec.get("c"),
        Some(JsonValue::Number(JsonNumber::Unsigned(u64::MAX)))
    ) && matches!(
        spec.get("d"),
        Some(JsonValue::Number(JsonNumber::Float(n))) if *n == 1.8446744073709552e19
    ) && matches!(
        spec.get("e"),
        Some(JsonValue::Number(JsonNumber::Float(n))) if *n == 1.5
    ) && matches!(spec.get("f"), Some(JsonValue::String(value)) if value == "😀")
}

fn refuses(text: &str, reason: &str, message: &str) -> bool {
    let Err(error) = RuntimeRegistry::from_json_text(text) else {
        return false;
    };
    error.code == ErrorCode::InvalidInput
        && error.message == message
        && error.details.len() == 1
        && error.details.get("reason") == Some(&JsonValue::String(format!("registry_{reason}")))
}

#[test]
fn case_1_zero_registry() {
    let input = r#"{"runtimes":[]}"#;
    assert!(accepts(input, R), "exact empty projection");
    assert!(
        matches!(
            load_embedded_runtime_registry(),
            Ok(registry) if matches!(
                registry.runtimes.as_slice(),
                [JsonValue::Object(manifest), JsonValue::Object(copilot), JsonValue::Object(muse), JsonValue::Object(agy), JsonValue::Object(pi), JsonValue::Object(grok)] if matches!(
                    manifest.get("metadata"),
                    Some(JsonValue::Object(metadata))
                        if metadata.get("id") == Some(&JsonValue::String("openai.codex".to_owned()))
                ) && matches!(
                    copilot.get("metadata"),
                    Some(JsonValue::Object(metadata))
                        if metadata.get("id") == Some(&JsonValue::String("github.copilot".to_owned()))
                ) && matches!(
                    muse.get("metadata"),
                    Some(JsonValue::Object(metadata))
                        if metadata.get("id") == Some(&JsonValue::String("meta.muse".to_owned()))
                ) && matches!(
                    agy.get("metadata"),
                    Some(JsonValue::Object(metadata))
                        if metadata.get("id") == Some(&JsonValue::String("google.agy".to_owned()))
                ) && matches!(
                    pi.get("metadata"),
                    Some(JsonValue::Object(metadata))
                        if metadata.get("id") == Some(&JsonValue::String("pi.pi".to_owned()))
                ) && matches!(
                    grok.get("metadata"),
                    Some(JsonValue::Object(metadata))
                        if metadata.get("id") == Some(&JsonValue::String("xai.grok".to_owned()))
                ) && matches!(
                    pi.get("metadata"),
                    Some(JsonValue::Object(metadata))
                        if metadata.get("id") == Some(&JsonValue::String("pi.pi".to_owned()))
                )
            )
        ),
        "embedded asset",
    );
}

#[test]
fn case_3_validator_remains_frozen() {
    let input = concat!(
        r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadat"#,
        r#"a":{"id":"plugin-a.runtime-a"},"spec":{}}]}"#,
    );
    assert!(accepts(input, M), "exact projection");
}

#[test]
fn case_9_size_before_syntax() {
    assert!(accepts(M, M), "accepted control");
    let mut input = String::from("{");
    for _ in 0..262_144 {
        input.push(' ');
    }
    assert!(
        refuses(&input, "too_large", "Embedded asset exceeds 262144 bytes."),
        "exact refusal",
    );
}

#[test]
fn case_10_malformed_json() {
    assert!(accepts(R, R), "accepted control");
    let input = r#"{"#;
    assert!(
        refuses(input, "bad_json", "Embedded asset is not valid JSON."),
        "exact refusal",
    );
}

#[test]
fn case_11_root_object_required() {
    assert!(accepts(R, R), "accepted control");
    let input = r#"[]"#;
    assert!(
        refuses(
            input,
            "wrong_root",
            "Embedded asset root must be an object."
        ),
        "exact refusal",
    );
}

#[test]
fn case_12_unknown_root_key() {
    assert!(accepts(R, R), "accepted control");
    let input = r#"{"runtimes":[],"x":0}"#;
    assert!(
        refuses(
            input,
            "unknown_key",
            "Embedded asset contains an unknown key."
        ),
        "exact refusal",
    );
}

#[test]
fn case_13_missing_root_field() {
    assert!(accepts(R, R), "accepted control");
    let input = r#"{}"#;
    assert!(
        refuses(
            input,
            "missing_field",
            "Embedded asset is missing a required field."
        ),
        "exact refusal",
    );
}

#[test]
fn case_14_root_array_type() {
    assert!(accepts(R, R), "accepted control");
    let input = r#"{"runtimes":false}"#;
    assert!(
        refuses(
            input,
            "wrong_type",
            "Embedded asset field has the wrong type."
        ),
        "exact refusal",
    );
}

#[test]
fn case_15_runtime_id_grammar() {
    assert!(accepts(M, M), "accepted control");
    let input = concat!(
        r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadat"#,
        r#"a":{"id":"runtime-a"},"spec":{}}]}"#,
    );
    assert!(
        refuses(
            input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn case_16_duplicate_row_identity() {
    assert!(accepts(M, M), "accepted control");
    let input = concat!(
        r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadat"#,
        r#"a":{"id":"plugin-a.runtime-a"},"spec":{}},{"kind":"#,
        r#""AgentRuntimePlugin","metadata":{"id":"plugin-a.ru"#,
        r#"ntime-a"},"spec":{}}]}"#,
    );
    assert!(
        refuses(
            input,
            "duplicate_id",
            "Embedded asset contains a duplicate identity."
        ),
        "exact refusal",
    );
}

#[test]
fn case_25_size_equality_accepted() {
    let mut input = String::from(R);
    for _ in 0..262_129 {
        input.push(' ');
    }
    assert!(accepts(&input, R), "exact projection");
}

#[test]
fn case_27_depth_64() {
    assert!(accepts(R, R), "accepted control");
    let mut input = String::from(r#"{"runtimes":[],"x":"#);
    for _ in 0..63 {
        input.push('[');
    }
    input.push('0');
    for _ in 0..63 {
        input.push(']');
    }
    input.push('}');
    assert!(
        refuses(
            &input,
            "unknown_key",
            "Embedded asset contains an unknown key."
        ),
        "exact refusal",
    );
}

#[test]
fn case_28_depth_65() {
    assert!(accepts(R, R), "accepted control");
    let mut input = String::from(r#"{"runtimes":[],"x":"#);
    for _ in 0..64 {
        input.push('[');
    }
    input.push('0');
    for _ in 0..64 {
        input.push(']');
    }
    input.push('}');
    assert!(
        refuses(&input, "bad_json", "Embedded asset is not valid JSON."),
        "exact refusal",
    );
}

#[test]
fn case_29_escaped_last_member_wins() {
    let input = r#"{"runtimes":false,"runtim\u0065s":[]}"#;
    assert!(accepts(input, R), "exact projection");
}

#[test]
fn case_30_numbers_unicode_preserved() {
    let input = concat!(
        r#"{"runtimes":[{"kind":"AgentRuntimePlugin","x":0,"m"#,
        r#"etadata":{"id":"plugin-a.runtime-a","x":0},"spec":"#,
        r#"{"a":-0,"b":9223372036854775807,"c":18446744073709"#,
        r#"551615,"d":18446744073709551616,"e":1.5,"f":"\ud83"#,
        r#"d\ude00"}}]}"#,
    );
    let expected = concat!(
        r#"{"runtimes":[{"kind":"AgentRuntimePlugin","x":0,"m"#,
        r#"etadata":{"id":"plugin-a.runtime-a","x":0},"spec":"#,
        r#"{"a":-0.0,"b":9223372036854775807,"c":184467440737"#,
        r#"09551615,"d":1.8446744073709552e+19,"e":1.5,"f":"😀"#,
        r#""}}]}"#,
    );
    assert!(accepts(input, expected), "exact projection");
    assert!(negative_zero(input), "negative zero sign survives");
}

#[test]
fn case_31_syntax_before_root_validation() {
    assert!(accepts(R, R), "accepted control");
    let input = r#"["#;
    assert!(
        refuses(input, "bad_json", "Embedded asset is not valid JSON."),
        "exact refusal",
    );
}

#[test]
fn case_33_manifest_presence_before_kind() {
    assert!(accepts(M, M), "accepted control");
    let input = r#"{"runtimes":[{"kind":"other-a"}]}"#;
    assert!(
        refuses(
            input,
            "missing_field",
            "Embedded asset is missing a required field."
        ),
        "exact refusal",
    );
}

#[test]
fn case_34_kind_before_metadata() {
    assert!(accepts(M, M), "accepted control");
    let input = concat!(
        r#"{"runtimes":[{"kind":"other-a","metadata":false,"s"#,
        r#"pec":false}]}"#,
    );
    assert!(
        refuses(
            input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn case_35_id_presence_before_spec() {
    assert!(accepts(M, M), "accepted control");
    let input = concat!(
        r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadat"#,
        r#"a":{},"spec":false}]}"#,
    );
    assert!(
        refuses(
            input,
            "missing_field",
            "Embedded asset is missing a required field."
        ),
        "exact refusal",
    );
}

#[test]
fn case_36_id_value_before_spec() {
    assert!(accepts(M, M), "accepted control");
    let input = concat!(
        r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadat"#,
        r#"a":{"id":"runtime-a"},"spec":false}]}"#,
    );
    assert!(
        refuses(
            input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn case_40_array_order() {
    assert!(accepts(M, M), "accepted control");
    let input = concat!(
        r#"{"runtimes":[{"kind":"other-a","metadata":{"id":"p"#,
        r#"lugin-a.runtime-a"},"spec":{}},false]}"#,
    );
    assert!(
        refuses(
            input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn case_41_rows_before_duplicates() {
    assert!(accepts(M, M), "accepted control");
    let input = concat!(
        r#"{"runtimes":[{"kind":"AgentRuntimePlugin","metadat"#,
        r#"a":{"id":"plugin-a.runtime-a"},"spec":{}},{"kind":"#,
        r#""AgentRuntimePlugin","metadata":{"id":"plugin-a.ru"#,
        r#"ntime-a"},"spec":{}},false]}"#,
    );
    assert!(
        refuses(
            input,
            "wrong_type",
            "Embedded asset field has the wrong type."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_row_not_object() {
    assert!(accepts(M, M), "accepted control");
    let input = r#"{"runtimes":[false]}"#.to_owned();
    assert!(
        refuses(
            &input,
            "wrong_type",
            "Embedded asset field has the wrong type."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_missing_kind() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace(r#""kind":"AgentRuntimePlugin","#, "");
    assert!(
        refuses(
            &input,
            "missing_field",
            "Embedded asset is missing a required field."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_missing_metadata() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace(r#","metadata":{"id":"plugin-a.runtime-a"}"#, "");
    assert!(
        refuses(
            &input,
            "missing_field",
            "Embedded asset is missing a required field."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_missing_spec() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace(r#","spec":{}"#, "");
    assert!(
        refuses(
            &input,
            "missing_field",
            "Embedded asset is missing a required field."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_kind_not_string() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace(r#""kind":"AgentRuntimePlugin""#, r#""kind":false"#);
    assert!(
        refuses(
            &input,
            "wrong_type",
            "Embedded asset field has the wrong type."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_kind_invalid() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace("AgentRuntimePlugin", "other-a");
    assert!(
        refuses(
            &input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_metadata_not_object() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace(r#"{"id":"plugin-a.runtime-a"}"#, "false");
    assert!(
        refuses(
            &input,
            "wrong_type",
            "Embedded asset field has the wrong type."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_missing_id() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace(r#""id":"plugin-a.runtime-a""#, "");
    assert!(
        refuses(
            &input,
            "missing_field",
            "Embedded asset is missing a required field."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_id_not_string() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace(r#""id":"plugin-a.runtime-a""#, r#""id":false"#);
    assert!(
        refuses(
            &input,
            "wrong_type",
            "Embedded asset field has the wrong type."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_spec_not_object() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace(r#""spec":{}"#, r#""spec":false"#);
    assert!(
        refuses(
            &input,
            "wrong_type",
            "Embedded asset field has the wrong type."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_id_empty_first() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace("plugin-a.runtime-a", ".runtime-a");
    assert!(
        refuses(
            &input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_id_empty_second() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace("plugin-a.runtime-a", "plugin-a.");
    assert!(
        refuses(
            &input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_id_forbidden_character() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace("plugin-a.runtime-a", "plugin_a.runtime-a");
    assert!(
        refuses(
            &input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_id_uppercase() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace("plugin-a.runtime-a", "Plugin-a.runtime-a");
    assert!(
        refuses(
            &input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_id_extra_dot() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace("plugin-a.runtime-a", "plugin-a.runtime-a.extra");
    assert!(
        refuses(
            &input,
            "invalid_value",
            "Embedded asset field has an invalid value."
        ),
        "exact refusal",
    );
}

#[test]
fn guard_size_above_limit() {
    let mut input = String::from(R);
    for _ in 0..262_129 {
        input.push(' ');
    }
    assert!(accepts(&input, R), "accepted control");
    input.push(' ');
    assert!(
        refuses(&input, "too_large", "Embedded asset exceeds 262144 bytes."),
        "exact refusal",
    );
}

#[test]
fn guard_syntax_truncated() {
    assert!(accepts(R, R), "accepted control");
    let input = R.trim_end_matches('}');
    assert!(
        refuses(input, "bad_json", "Embedded asset is not valid JSON."),
        "exact refusal",
    );
}

#[test]
fn guard_id_digits_accepted() {
    assert!(accepts(M, M), "accepted control");
    let input = M.replace("plugin-a.runtime-a", "plugin-1.runtime-1");
    assert!(accepts(&input, &input), "digits are preserved");
}

#[test]
fn guard_metadata_presence_before_kind() {
    assert!(accepts(M, M), "accepted control");
    let input = M
        .replace("AgentRuntimePlugin", "other-a")
        .replace(r#","metadata":{"id":"plugin-a.runtime-a"}"#, "");
    assert!(
        refuses(
            &input,
            "missing_field",
            "Embedded asset is missing a required field."
        ),
        "presence precedes kind",
    );
}

#[test]
fn guard_spec_presence_before_kind() {
    assert!(accepts(M, M), "accepted control");
    let input = M
        .replace("AgentRuntimePlugin", "other-a")
        .replace(r#","spec":{}"#, "");
    assert!(
        refuses(
            &input,
            "missing_field",
            "Embedded asset is missing a required field."
        ),
        "presence precedes kind",
    );
}

#[test]
fn embedded_registry_covers_six_first_release_runtimes() {
    let registry = load_embedded_runtime_registry().unwrap();
    let ids: Vec<String> = registry
        .runtimes
        .iter()
        .filter_map(|manifest| match manifest {
            JsonValue::Object(fields) => match fields.get("metadata") {
                Some(JsonValue::Object(meta)) => match meta.get("id") {
                    Some(JsonValue::String(id)) => Some(id.clone()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
        .collect();
    for id in [
        "openai.codex",
        "meta.muse",
        "github.copilot",
        "google.agy",
        "xai.grok",
        "pi.pi",
    ] {
        assert_eq!(
            ids.iter().filter(|item| item.as_str() == id).count(),
            1,
            "{id}"
        );
    }
    assert_eq!(ids.len(), 6);
}
