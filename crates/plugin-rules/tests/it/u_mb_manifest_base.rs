use std::collections::BTreeMap;

use wefton_contracts::proto_vocab::{PluginCategory, PluginState};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_plugin_rules::manifest::{
    ManifestFormat, ManifestKind, PluginTransition, api_version, assert_transition, can_transition,
    digest_of, lifecycle_transitions, manifest_category, max_manifest_bytes, parse_manifest_text,
    prompt_placeholder,
};

fn detail(reason: &str) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([("reason".to_owned(), JsonValue::String(reason.to_owned()))])
}

fn expected_object() -> JsonValue {
    JsonValue::Object(BTreeMap::from([(
        "items".to_owned(),
        JsonValue::Array(vec![
            JsonValue::String("text".to_owned()),
            JsonValue::Number(JsonNumber::Signed(7)),
            JsonValue::Number(JsonNumber::Float(1.5)),
            JsonValue::Bool(true),
            JsonValue::Null,
            JsonValue::Object(BTreeMap::from([(
                "inner".to_owned(),
                JsonValue::String("yes".to_owned()),
            )])),
        ]),
    )]))
}

#[test]
fn version() {
    assert_eq!(api_version(), "wefton.dev/v1alpha1");
}

#[test]
fn size_cap() {
    assert_eq!(max_manifest_bytes(), 262_144);
}

#[test]
fn placeholder() {
    assert_eq!(prompt_placeholder(), "{prompt}");
}

#[test]
fn category_agentruntime() {
    assert_eq!(
        manifest_category(ManifestKind::AgentRuntimePlugin),
        PluginCategory::AgentRuntime
    );
}

#[test]
fn category_modelprovider() {
    assert_eq!(
        manifest_category(ManifestKind::ModelProviderPlugin),
        PluginCategory::ModelProvider
    );
}

#[test]
fn category_tool() {
    assert_eq!(
        manifest_category(ManifestKind::ToolPlugin),
        PluginCategory::Tool
    );
}

#[test]
fn category_frontend() {
    assert_eq!(
        manifest_category(ManifestKind::FrontendPlugin),
        PluginCategory::Frontend
    );
}

#[test]
fn category_mcpconnector() {
    assert_eq!(
        manifest_category(ManifestKind::McpConnectorPlugin),
        PluginCategory::McpConnector
    );
}

#[test]
fn digest_of_empty_bytes() {
    assert_eq!(
        digest_of(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn digest_abc() {
    assert_eq!(
        digest_of(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    );
}

#[test]
fn json_object() {
    assert!(
        parse_manifest_text(
            "{\"items\":[\"text\",7,1.5,true,null,{\"inner\":\"yes\"}]}",
            ManifestFormat::Json,
        )
        .unwrap()
            == expected_object(),
        "json_object: decoded value differs",
    );
}

#[test]
fn yaml_object() {
    assert!(
        parse_manifest_text(
            "items: [text, 7, 1.5, true, null, {inner: yes}]",
            ManifestFormat::Yaml,
        )
        .unwrap()
            == expected_object(),
        "yaml_object: decoded value differs",
    );
}

#[test]
fn json_scalar() {
    assert!(
        parse_manifest_text("42", ManifestFormat::Json).unwrap()
            == JsonValue::Number(JsonNumber::Signed(42)),
        "json_scalar: decoded value differs",
    );
}

#[test]
fn yaml_scalar() {
    assert!(
        parse_manifest_text("42", ManifestFormat::Yaml).unwrap()
            == JsonValue::Number(JsonNumber::Signed(42)),
        "yaml_scalar: decoded value differs",
    );
}

#[test]
fn json_array() {
    assert!(
        parse_manifest_text("[true, null]", ManifestFormat::Json).unwrap()
            == JsonValue::Array(vec![JsonValue::Bool(true), JsonValue::Null]),
        "json_array: decoded value differs",
    );
}

#[test]
fn yaml_array() {
    assert!(
        parse_manifest_text("[true, null]", ManifestFormat::Yaml).unwrap()
            == JsonValue::Array(vec![JsonValue::Bool(true), JsonValue::Null]),
        "yaml_array: decoded value differs",
    );
}

#[test]
fn yaml_empty() {
    assert!(
        parse_manifest_text("", ManifestFormat::Yaml).unwrap() == JsonValue::Null,
        "yaml_empty: decoded value differs",
    );
}

#[test]
fn json_empty_string() {
    assert!(
        parse_manifest_text("\"\"", ManifestFormat::Json).unwrap()
            == JsonValue::String(String::new()),
        "json_empty_string: decoded value differs",
    );
}

#[test]
fn json_empty() {
    let error = parse_manifest_text("", ManifestFormat::Json).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid json", "message");
    let reason = serde_json::from_str::<serde_json::Value>("")
        .unwrap_err()
        .to_string();
    assert!(!reason.is_empty(), "parser reason");
    assert!(error.details == detail(&reason), "details");
}

#[test]
fn invalid_json() {
    let error = parse_manifest_text("[", ManifestFormat::Json).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid json", "message");
    let reason = serde_json::from_str::<serde_json::Value>("[")
        .unwrap_err()
        .to_string();
    assert!(!reason.is_empty(), "parser reason");
    assert!(error.details == detail(&reason), "details");
}

#[test]
fn invalid_yaml() {
    let error = parse_manifest_text("[", ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    let reason = yaml_rust2::YamlLoader::load_from_str("[")
        .unwrap_err()
        .to_string();
    assert!(!reason.is_empty(), "parser reason");
    assert!(error.details == detail(&reason), "details");
}

#[test]
fn yaml_nonstring_key() {
    let error = parse_manifest_text("{1: x}", ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(
        error.details == detail("mapping key is not a string"),
        "details"
    );
}

#[test]
fn yaml_duplicate() {
    let error = parse_manifest_text("{a: 1, a: 2}", ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(error.details == detail("duplicate mapping key"), "details");
}

#[test]
fn yaml_documents() {
    let error = parse_manifest_text("--- 1\n--- 2", ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(error.details == detail("multiple documents"), "details");
}

#[test]
fn yaml_infinite() {
    let error = parse_manifest_text(".inf", ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(error.details == detail("non-finite number"), "details");
}

#[test]
fn yaml_integer_overflow() {
    let error = parse_manifest_text("18446744073709551616", ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(error.details == detail("number out of range"), "details");
}

#[test]
fn yaml_unresolved_alias() {
    let error = parse_manifest_text("*missing", ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(error.details == detail("unresolved alias"), "details");
}

#[test]
fn yaml_string_key() {
    assert!(
        parse_manifest_text("{a: x}", ManifestFormat::Yaml).unwrap()
            == JsonValue::Object(BTreeMap::from([(
                "a".to_owned(),
                JsonValue::String("x".to_owned())
            )])),
        "yaml_string_key: decoded value differs",
    );
}

#[test]
fn yaml_distinct_keys() {
    assert!(
        parse_manifest_text("{a: 1, b: 2}", ManifestFormat::Yaml).unwrap()
            == JsonValue::Object(BTreeMap::from([
                ("a".to_owned(), JsonValue::Number(JsonNumber::Signed(1))),
                ("b".to_owned(), JsonValue::Number(JsonNumber::Signed(2))),
            ])),
        "yaml_distinct_keys: decoded value differs",
    );
}

#[test]
fn yaml_float() {
    assert!(
        parse_manifest_text("1.5", ManifestFormat::Yaml).unwrap()
            == JsonValue::Number(JsonNumber::Float(1.5)),
        "yaml_float: decoded value differs",
    );
}

#[test]
fn yaml_integer_max() {
    assert!(
        parse_manifest_text("18446744073709551615", ManifestFormat::Yaml).unwrap()
            == JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
        "yaml_integer_max: decoded value differs",
    );
}

#[test]
fn json_size_262143() {
    let text = format!("\"{}\"", "a".repeat(262141));
    assert!(
        parse_manifest_text(&text, ManifestFormat::Json).unwrap()
            == JsonValue::String("a".repeat(262141)),
        "json_size_262143: decoded value differs",
    );
}

#[test]
fn json_size_262144() {
    let text = format!("\"{}\"", "a".repeat(262142));
    assert!(
        parse_manifest_text(&text, ManifestFormat::Json).unwrap()
            == JsonValue::String("a".repeat(262142)),
        "json_size_262144: decoded value differs",
    );
}

#[test]
fn json_size_262145() {
    let text = format!("\"{}\"", "a".repeat(262143));
    let error = parse_manifest_text(&text, ManifestFormat::Json).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "manifest is larger than 262144 bytes",
        "message"
    );
    assert!(error.details == BTreeMap::new(), "details");
}

#[test]
fn json_depth_64() {
    let text = format!("{}{}{}", "[".repeat(64), "0", "]".repeat(64));
    let mut expected = JsonValue::Number(JsonNumber::Signed(0));
    for _ in 0..64 {
        expected = JsonValue::Array(vec![expected]);
    }
    assert!(
        parse_manifest_text(&text, ManifestFormat::Json).unwrap() == expected,
        "json_depth_64: decoded value differs",
    );
}

#[test]
fn json_depth_65() {
    let text = format!("{}{}{}", "[".repeat(65), "0", "]".repeat(65));
    let error = parse_manifest_text(&text, ManifestFormat::Json).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid json", "message");
    assert!(error.details == detail("nesting too deep"), "details");
}

#[test]
fn yaml_size_262143() {
    let text = format!("\"{}\"", "a".repeat(262141));
    assert!(
        parse_manifest_text(&text, ManifestFormat::Yaml).unwrap()
            == JsonValue::String("a".repeat(262141)),
        "yaml_size_262143: decoded value differs",
    );
}

#[test]
fn yaml_size_262144() {
    let text = format!("\"{}\"", "a".repeat(262142));
    assert!(
        parse_manifest_text(&text, ManifestFormat::Yaml).unwrap()
            == JsonValue::String("a".repeat(262142)),
        "yaml_size_262144: decoded value differs",
    );
}

#[test]
fn yaml_size_262145() {
    let text = format!("\"{}\"", "a".repeat(262143));
    let error = parse_manifest_text(&text, ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "manifest is larger than 262144 bytes",
        "message"
    );
    assert!(error.details == BTreeMap::new(), "details");
}

#[test]
fn yaml_depth_64() {
    let text = format!("{}{}{}", "[".repeat(64), "0", "]".repeat(64));
    let mut expected = JsonValue::Number(JsonNumber::Signed(0));
    for _ in 0..64 {
        expected = JsonValue::Array(vec![expected]);
    }
    assert!(
        parse_manifest_text(&text, ManifestFormat::Yaml).unwrap() == expected,
        "yaml_depth_64: decoded value differs",
    );
}

#[test]
fn yaml_depth_65() {
    let text = format!("{}{}{}", "[".repeat(65), "0", "]".repeat(65));
    let error = parse_manifest_text(&text, ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(error.details == detail("nesting too deep"), "details");
}

#[test]
fn json_multibyte_size() {
    let text = format!("\"{}\"", "é".repeat(131073));
    let error = parse_manifest_text(&text, ManifestFormat::Json).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "manifest is larger than 262144 bytes",
        "message"
    );
    assert!(error.details == BTreeMap::new(), "details");
}

#[test]
fn edge_count() {
    assert_eq!(lifecycle_transitions().len(), 53);
}

#[test]
fn edge_first() {
    assert_eq!(
        lifecycle_transitions().first().cloned(),
        Some(PluginTransition {
            from: PluginState::Discovered,
            to: PluginState::TrustReview,
        }),
    );
}

#[test]
fn edge_last() {
    assert_eq!(
        lifecycle_transitions().last().cloned(),
        Some(PluginTransition {
            from: PluginState::Removed,
            to: PluginState::Discovered,
        }),
    );
}

#[test]
fn all_state_pairs() {
    let states = [
        PluginState::Discovered,
        PluginState::TrustReview,
        PluginState::Installed,
        PluginState::Unconfigured,
        PluginState::AuthRequired,
        PluginState::Probed,
        PluginState::Ready,
        PluginState::Draining,
        PluginState::Disabled,
        PluginState::Removed,
        PluginState::Incompatible,
        PluginState::Quarantined,
        PluginState::Updating,
        PluginState::Failed,
        PluginState::UnsupportedOs,
    ];
    let edges = lifecycle_transitions();
    for from in &states {
        for to in &states {
            let expected = edges
                .iter()
                .any(|edge| &edge.from == from && &edge.to == to);
            assert_eq!(can_transition(from.clone(), to.clone()), expected);
        }
    }
}

#[test]
fn legal_discovered() {
    assert_eq!(
        assert_transition(PluginState::Discovered, PluginState::TrustReview),
        Ok(())
    );
}

#[test]
fn legal_probed() {
    assert_eq!(
        assert_transition(PluginState::Probed, PluginState::Ready),
        Ok(())
    );
}

#[test]
fn legal_removed() {
    assert_eq!(
        assert_transition(PluginState::Removed, PluginState::Discovered),
        Ok(())
    );
}

#[test]
fn illegal_ready_installed() {
    let error = assert_transition(PluginState::Ready, PluginState::Installed).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
    assert!(
        error.message == "plugin lifecycle READY -> INSTALLED is not allowed",
        "message"
    );
    let expected = BTreeMap::from([
        ("from".to_owned(), JsonValue::String("READY".to_owned())),
        ("to".to_owned(), JsonValue::String("INSTALLED".to_owned())),
    ]);
    assert!(error.details == expected, "details");
}

#[test]
fn illegal_removed_ready() {
    let error = assert_transition(PluginState::Removed, PluginState::Ready).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
    assert!(
        error.message == "plugin lifecycle REMOVED -> READY is not allowed",
        "message"
    );
    let expected = BTreeMap::from([
        ("from".to_owned(), JsonValue::String("REMOVED".to_owned())),
        ("to".to_owned(), JsonValue::String("READY".to_owned())),
    ]);
    assert!(error.details == expected, "details");
}

#[test]
fn illegal_discovered_ready() {
    let error = assert_transition(PluginState::Discovered, PluginState::Ready).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
    assert!(
        error.message == "plugin lifecycle DISCOVERED -> READY is not allowed",
        "message"
    );
    let expected = BTreeMap::from([
        (
            "from".to_owned(),
            JsonValue::String("DISCOVERED".to_owned()),
        ),
        ("to".to_owned(), JsonValue::String("READY".to_owned())),
    ]);
    assert!(error.details == expected, "details");
}

#[test]
fn illegal_ready_ready() {
    let error = assert_transition(PluginState::Ready, PluginState::Ready).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
    assert!(
        error.message == "plugin lifecycle READY -> READY is not allowed",
        "message"
    );
    let expected = BTreeMap::from([
        ("from".to_owned(), JsonValue::String("READY".to_owned())),
        ("to".to_owned(), JsonValue::String("READY".to_owned())),
    ]);
    assert!(error.details == expected, "details");
}

#[test]
fn transition_to_ready() {
    assert!(can_transition(PluginState::Probed, PluginState::Ready));
}

#[test]
fn yaml_whitespace() {
    assert!(
        parse_manifest_text("  ", ManifestFormat::Yaml).unwrap() == JsonValue::Null,
        "yaml_whitespace: decoded value differs",
    );
}

#[test]
fn yaml_unicode() {
    assert!(
        parse_manifest_text("é", ManifestFormat::Yaml).unwrap()
            == JsonValue::String("é".to_owned()),
        "yaml_unicode: decoded value differs",
    );
}

#[test]
fn yaml_repeated() {
    assert!(
        parse_manifest_text("[x, x]", ManifestFormat::Yaml).unwrap()
            == JsonValue::Array(vec![
                JsonValue::String("x".into()),
                JsonValue::String("x".into())
            ]),
        "yaml_repeated: decoded value differs",
    );
}

#[test]
fn legal_ready() {
    assert_eq!(
        assert_transition(PluginState::Ready, PluginState::Draining),
        Ok(())
    );
}

#[test]
fn json_ascii_size_control() {
    let text = format!("\"{}\"", "a".repeat(131073));
    assert!(
        parse_manifest_text(&text, ManifestFormat::Json).unwrap()
            == JsonValue::String("a".repeat(131073)),
        "json_ascii_size_control: decoded value differs",
    );
}

#[test]
fn digest_whitespace() {
    assert_eq!(
        digest_of(b" "),
        "36a9e7f1c95b82ffb99743e0c5c4ce95d83c9a430aac59f84ef3cbfab6145068",
    );
}

#[test]
fn digest_unicode() {
    assert_eq!(
        digest_of("é".as_bytes()),
        "4a99557e4033c3539de2eb65472017cad5f9557f7a0625a09f1c3f6e2ba69c4c",
    );
}

#[test]
fn digest_repeated() {
    assert_eq!(
        digest_of(b"aa"),
        "961b6dd3ede3cb8ecbaacbd68de040cd78eb2ed5889130cceb4c49268ea4d506",
    );
}

#[test]
fn digest_large() {
    assert_eq!(
        digest_of(&vec![b'a'; 262_145]),
        "c592f4a6b099700b5050ce8bc67367f0c8f44810203124e86405c3e7b6f1a2ba",
    );
}

fn alias_doubling_document(levels: usize) -> String {
    let mut text = "a0: &a0 [x]\n".to_owned();
    for level in 1..=levels {
        let previous = level - 1;
        text.push_str(&format!(
            "a{level}: &a{level} [*a{previous}, *a{previous}]\n"
        ));
    }
    text
}

#[test]
fn yaml_alias_expansion_budget() {
    let text = alias_doubling_document(30);
    let error = parse_manifest_text(&text, ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(
        error.details == detail("alias expansion too large"),
        "details"
    );
}

#[test]
fn yaml_alias_small_resolved() {
    let value = JsonValue::Array(vec![JsonValue::String("x".to_owned())]);
    let expected = JsonValue::Object(BTreeMap::from([
        ("a".to_owned(), value.clone()),
        ("b".to_owned(), value.clone()),
        ("c".to_owned(), value),
    ]));
    let text = "a: &a [x]\nb: *a\nc: *a\n";
    assert!(
        parse_manifest_text(text, ManifestFormat::Yaml) == Ok(expected),
        "yaml_alias_small_resolved: decoded value differs",
    );
}

#[test]
fn yaml_alias_budget_boundary_ok() {
    let text = alias_doubling_document(10);
    let parsed = parse_manifest_text(&text, ManifestFormat::Yaml).unwrap();
    let JsonValue::Object(values) = parsed else {
        panic!("expected YAML mapping");
    };
    let mut expected = JsonValue::Array(vec![JsonValue::String("x".to_owned())]);
    for _ in 1..=10 {
        expected = JsonValue::Array(vec![expected.clone(), expected]);
    }
    assert!(
        values.get("a10") == Some(&expected),
        "yaml_alias_budget_boundary_ok: decoded value differs",
    );
    let Some(JsonValue::Array(last)) = values.get("a10") else {
        panic!("expected final sequence");
    };
    assert!(
        matches!(last.as_slice(), [_, _]),
        "final sequence has two elements",
    );
}

fn alias_string_document(length: usize, levels: usize) -> String {
    let mut text = format!("a0: &a0 [\"{}\"]\n", "x".repeat(length));
    for level in 1..=levels {
        let previous = level - 1;
        text.push_str(&format!(
            "a{level}: &a{level} [*a{previous}, *a{previous}]\n"
        ));
    }
    text
}

#[test]
fn yaml_alias_string_expansion_budget() {
    let text = alias_string_document(100_000, 13);
    assert!(text.len() < 262_144, "document fits manifest limit");
    let error = parse_manifest_text(&text, ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(
        error.details == detail("alias expansion too large"),
        "details"
    );
}

#[test]
fn yaml_alias_budget_upper_bound() {
    let text = alias_doubling_document(14);
    let error = parse_manifest_text(&text, ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(
        error.details == detail("alias expansion too large"),
        "details"
    );
}

#[test]
fn yaml_alias_string_budget_upper_bound() {
    let text = alias_string_document(1_024, 13);
    let error = parse_manifest_text(&text, ManifestFormat::Yaml).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message == "manifest is not valid yaml", "message");
    assert!(
        error.details == detail("alias expansion too large"),
        "details"
    );
}

#[test]
fn yaml_alias_large_string_control() {
    let text = alias_string_document(100_000, 0);
    let expected = JsonValue::Object(BTreeMap::from([(
        "a0".to_owned(),
        JsonValue::Array(vec![JsonValue::String("x".repeat(100_000))]),
    )]));
    assert!(
        parse_manifest_text(&text, ManifestFormat::Yaml) == Ok(expected),
        "value"
    );
}

#[test]
fn yaml_alias_string_budget_control() {
    let text = alias_string_document(1_024, 10);
    let parsed = parse_manifest_text(&text, ManifestFormat::Yaml).unwrap();
    let JsonValue::Object(values) = parsed else {
        panic!("expected YAML mapping");
    };
    let mut expected = JsonValue::Array(vec![JsonValue::String("x".repeat(1_024))]);
    for _ in 1..=10 {
        expected = JsonValue::Array(vec![expected.clone(), expected]);
    }
    assert!(values.get("a10") == Some(&expected), "value");
}
