use wefton_environment_rules::native_catalog::{
    NativeCatalog, RuntimeSourceRecord, native_catalog,
};
use wefton_foundation::core_error::{JsonValue, WeftonError};

#[test]
fn native_catalog_declarations_match_the_sheet() {
    let _decoder: fn(&str) -> Result<NativeCatalog, WeftonError> = NativeCatalog::from_json_text;
    let _loader: fn() -> Result<NativeCatalog, WeftonError> = native_catalog;

    let source = RuntimeSourceRecord {
        runtime_id: String::new(),
        adapter: String::new(),
        sources: Vec::new(),
        prerequisites: Vec::new(),
    };
    let _: &Vec<JsonValue> = &source.sources;
    let _: &Vec<JsonValue> = &source.prerequisites;

    let catalog = NativeCatalog {
        profiles: Vec::new(),
        postures: Vec::new(),
        native_sources: vec![source],
    };
    let _: Vec<JsonValue> = catalog.profiles;
    let _: Vec<JsonValue> = catalog.postures;
    let _: Vec<RuntimeSourceRecord> = catalog.native_sources;
}

fn accepts_declared_traits<T: std::fmt::Debug + Clone + PartialEq>() {}

#[test]
fn catalog_records_retain_declared_traits() {
    accepts_declared_traits::<RuntimeSourceRecord>();
    accepts_declared_traits::<NativeCatalog>();
}

#[test]
fn selection_and_prerequisites_match_validated_records() {
    use std::collections::BTreeMap;
    use wefton_environment_rules::native_catalog::{select_runtime, validate_prerequisites};
    use wefton_foundation::core_error::ErrorCode;

    let prerequisite = JsonValue::Object(BTreeMap::from([
        ("id".into(), JsonValue::String("tool-a".into())),
        (
            "remediation".into(),
            JsonValue::String("Provide tool-a.".into()),
        ),
    ]));
    let row = RuntimeSourceRecord {
        runtime_id: "plugin-a.runtime-a".into(),
        adapter: "adapter-a".into(),
        sources: vec![],
        prerequisites: vec![prerequisite],
    };
    let catalog = NativeCatalog {
        profiles: vec![],
        postures: vec![],
        native_sources: vec![row.clone()],
    };
    assert_eq!(select_runtime(&catalog, "plugin-a.runtime-a").unwrap(), row);
    let absent = select_runtime(&catalog, "PLUGIN-A.RUNTIME-A").unwrap_err();
    assert_eq!(absent.code, ErrorCode::NotFound);
    assert_eq!(absent.message, "Runtime has no native source record.");
    assert_eq!(
        absent.details,
        BTreeMap::from([(
            "reason".into(),
            JsonValue::String("native_source_missing".into())
        )])
    );
    let error = validate_prerequisites(&row, &[]).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "Required runtime prerequisites are missing.");
    assert_eq!(
        error.details,
        BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("prerequisites_missing".into())
            ),
            (
                "missing".into(),
                JsonValue::Array(vec![JsonValue::String("tool-a".into())])
            ),
            (
                "remediation".into(),
                JsonValue::Array(vec![JsonValue::String("Provide tool-a.".into())])
            ),
        ])
    );
    assert_eq!(validate_prerequisites(&row, &["tool-a".into()]), Ok(()));
}

#[test]
fn public_catalog_loader_and_schema_controls() {
    use wefton_environment_rules::native_catalog::select_runtime;
    use wefton_foundation::core_error::ErrorCode;
    let empty =
        NativeCatalog::from_json_text(r#"{"profiles":[],"postures":[],"native_sources":[]}"#)
            .unwrap();
    assert_eq!(empty.profiles, Vec::<JsonValue>::new());
    assert_eq!(empty.postures, Vec::<JsonValue>::new());
    assert_eq!(empty.native_sources, Vec::<RuntimeSourceRecord>::new());
    let embedded = native_catalog().unwrap();
    assert_eq!(embedded.native_sources, Vec::<RuntimeSourceRecord>::new());
    assert_eq!(
        embedded,
        NativeCatalog::from_json_text(include_str!(
            "../../../../assets/runtimes/runtime_records.json"
        ))
        .unwrap()
    );
    let text = r#"{"profiles":[],"postures":[],"native_sources":[{"runtime_id":"plugin-a.runtime-a","adapter":"a","sources":[],"prerequisites":[{"id":"tool-a","remediation":"Provide tool-a."}]}]}"#;
    let catalog = NativeCatalog::from_json_text(text).unwrap();
    let row = select_runtime(&catalog, "plugin-a.runtime-a").unwrap();
    assert_eq!(row.runtime_id, "plugin-a.runtime-a");
    assert_eq!(row.adapter, "a");
    assert_eq!(row.sources, Vec::<JsonValue>::new());
    assert_eq!(
        row.prerequisites,
        vec![JsonValue::Object(std::collections::BTreeMap::from([
            ("id".into(), JsonValue::String("tool-a".into())),
            (
                "remediation".into(),
                JsonValue::String("Provide tool-a.".into())
            ),
        ]))]
    );
    let error =
        NativeCatalog::from_json_text(&text.replace("\"adapter\":\"a\"", "\"adapter\":false"))
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "Embedded asset field has the wrong type.");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("records_wrong_type".into()))
    );
    assert_eq!(error.details.len(), 1);
}

fn catalog_error(text: &str, reason: &str, message: &str) {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::ErrorCode;

    let error = NativeCatalog::from_json_text(text).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, message);
    assert_eq!(
        error.details,
        BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))])
    );
}

#[test]
fn catalog_public_size_depth_and_syntax_boundaries() {
    let valid = r#"{"profiles":[],"postures":[],"native_sources":[]}"#;
    let padded = format!("{}{}", valid, " ".repeat(262_144 - valid.len()));
    assert_eq!(
        NativeCatalog::from_json_text(&padded)
            .unwrap()
            .native_sources,
        vec![]
    );
    catalog_error(
        &(padded + " "),
        "records_too_large",
        "Embedded asset exceeds 262144 bytes.",
    );
    let nested = |n: usize| format!("{}0{}", "[".repeat(n), "]".repeat(n));
    catalog_error(
        &nested(64),
        "records_wrong_root",
        "Embedded asset root must be an object.",
    );
    catalog_error(
        &nested(65),
        "records_bad_json",
        "Embedded asset is not valid JSON.",
    );
    for text in ["", "{} trailing", "[1,]", r#"{"x":"\uD800"}"#] {
        catalog_error(
            text,
            "records_bad_json",
            "Embedded asset is not valid JSON.",
        );
    }
}

#[test]
fn catalog_public_numbers_and_unicode_duplicate_members() {
    let tail = r#", "profiles":[],"postures":[],"native_sources":[]}"#;
    for number in [
        "-0",
        "9223372036854775807",
        "9223372036854775808",
        "18446744073709551615",
        "18446744073709551616",
        "1.5e2",
    ] {
        let text = format!(r#"{{"profiles":{number}{tail}"#);
        assert_eq!(
            NativeCatalog::from_json_text(&text).unwrap().profiles,
            vec![]
        );
    }
    for number in ["01", "1e9999", "-", "1."] {
        let text = format!(r#"{{"profiles":{number}{tail}"#);
        catalog_error(
            &text,
            "records_bad_json",
            "Embedded asset is not valid JSON.",
        );
    }
    let text = r#"{"profiles":false,"\u0070rofiles":[],"postures":[],"native_sources":[{"runtime_id":"a.b","adapter":"a","sources":[],"prerequisites":[{"id":"tool","remediation":"\uD83D\uDE80"}]}]}"#;
    let catalog = NativeCatalog::from_json_text(text).unwrap();
    let JsonValue::Object(prerequisite) = &catalog.native_sources[0].prerequisites[0] else {
        panic!("expected prerequisite object");
    };
    assert_eq!(
        prerequisite.get("remediation"),
        Some(&JsonValue::String("🚀".into()))
    );
}

#[test]
fn catalog_public_validation_order_and_schema_errors() {
    let invalid = "Embedded asset field has an invalid value.";
    let bad_json = "Embedded asset is not valid JSON.";
    catalog_error(
        r#"{"extra":false, "profiles":[}"#,
        "records_bad_json",
        bad_json,
    );
    catalog_error(
        r#"{"extra":false}"#,
        "records_unknown_key",
        "Embedded asset contains an unknown key.",
    );
    catalog_error(
        r#"{}"#,
        "records_missing_field",
        "Embedded asset is missing a required field.",
    );
    catalog_error(
        r#"{"profiles":false,"postures":false,"native_sources":false}"#,
        "records_wrong_type",
        "Embedded asset field has the wrong type.",
    );
    let template = r#"{"profiles":[],"postures":[],"native_sources":[{"runtime_id":"a.b","adapter":"a","sources":[],"prerequisites":[{"id":"tool","remediation":"Provide tool."}]}]}"#;
    assert_eq!(
        NativeCatalog::from_json_text(template)
            .unwrap()
            .native_sources[0]
            .runtime_id,
        "a.b"
    );
    catalog_error(
        &template.replace("\"id\":\"tool\"", "\"id\":\"Bad\""),
        "records_invalid_value",
        invalid,
    );
    catalog_error(
        &template.replace("\"remediation\":\"Provide tool.\"", "\"extra\":false"),
        "records_unknown_key",
        "Embedded asset contains an unknown key.",
    );
    catalog_error(
        &template.replace(",\"remediation\":\"Provide tool.\"", ""),
        "records_missing_field",
        "Embedded asset is missing a required field.",
    );
}

#[test]
fn catalog_public_selection_and_prerequisite_order() {
    use std::collections::BTreeMap;
    use wefton_environment_rules::native_catalog::{select_runtime, validate_prerequisites};
    use wefton_foundation::core_error::ErrorCode;

    let text = r#"{"profiles":[],"postures":[],"native_sources":[{"runtime_id":"a.b","adapter":"a","sources":[],"prerequisites":[{"id":"first","remediation":"First."},{"id":"second","remediation":"Second."}]}]}"#;
    let catalog = NativeCatalog::from_json_text(text).unwrap();
    let row = select_runtime(&catalog, "a.b").unwrap();
    assert_eq!(row, catalog.native_sources[0]);
    let missing = select_runtime(&catalog, "A.b").unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_eq!(missing.message, "Runtime has no native source record.");
    assert_eq!(
        missing.details,
        BTreeMap::from([(
            "reason".into(),
            JsonValue::String("native_source_missing".into())
        )])
    );
    let error = validate_prerequisites(&row, &["unknown".into()]).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "Required runtime prerequisites are missing.");
    assert_eq!(
        error.details,
        BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("prerequisites_missing".into())
            ),
            (
                "missing".into(),
                JsonValue::Array(vec![
                    JsonValue::String("first".into()),
                    JsonValue::String("second".into())
                ])
            ),
            (
                "remediation".into(),
                JsonValue::Array(vec![
                    JsonValue::String("First.".into()),
                    JsonValue::String("Second.".into())
                ])
            ),
        ])
    );
    assert_eq!(
        validate_prerequisites(
            &row,
            &[
                "second".into(),
                "first".into(),
                "first".into(),
                "unknown".into()
            ]
        ),
        Ok(())
    );
}

#[test]
fn catalog_public_source_url_and_identity_schema() {
    let source = r#"{"version":"1","os":"linux","architecture":"x86_64","url":"https://example.com/a","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","checksum_url":"https://example.com/sum","format":"raw","executable":"bin/run","assets":[]}"#;
    let text = format!(
        r#"{{"profiles":[],"postures":[],"native_sources":[{{"runtime_id":"a.b","adapter":"a","sources":[{source}],"prerequisites":[]}}]}}"#
    );
    let catalog = NativeCatalog::from_json_text(&text).unwrap();
    assert_eq!(catalog.native_sources[0].runtime_id, "a.b");
    for url in [
        "http://example.com/a",
        "https://user@example.com/a",
        "https://example.com:443/a",
        "https://example.com:444/a",
        "https://example.com/a?x=1",
    ] {
        catalog_error(
            &text.replace("https://example.com/a", url),
            "records_invalid_value",
            "Embedded asset field has an invalid value.",
        );
    }
    catalog_error(
        &text.replace("\"format\":\"raw\",", ""),
        "records_missing_field",
        "Embedded asset is missing a required field.",
    );
    catalog_error(
        &text.replace("\"assets\":[]", "\"assets\":[\"../escape\"]"),
        "records_invalid_value",
        "Embedded asset field has an invalid value.",
    );
    catalog_error(
        &text.replace(source, &format!("{source},{source}")),
        "records_duplicate_id",
        "Embedded asset contains a duplicate identity.",
    );
}

mod native_catalog {
    use wefton_environment_rules::native_catalog::{load_native_catalog, native_catalog};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    const GOOD_PROFILE: &str = r#"{"runtime_id":"plugin-a.runtime-a","mode":"a","executable_template":"install:a","argv_template":["run"],"cwd_alias":{"kind":"work"},"state_dir_ref":"policy:stateIdentity","sign_in_access":"none","extra_read_roots":[],"extra_write_roots":[],"enumerate_paths":[],"env_fixes":{},"wrapper_choice":"direct","nested_sandbox":"disabled-for-run","prompt_input_route":"stdin","multi_vendor":false}"#;

    fn catalog(profiles: &str) -> String {
        format!(r#"{{"profiles":[{profiles}],"postures":[],"native_sources":[]}}"#)
    }

    fn refusal(text: &str, reason: &str, message: &str) {
        let error = load_native_catalog(text).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.message, message);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(reason.into()))
        );
        assert_eq!(error.details.len(), 1);
    }

    #[test]
    fn model_pools_shape_validates() {
        let pools = r#""model_pools":[{"pool":"gemini","label":"Gemini Models","models":["Gemini Neon"]},{"pool":"3p","label":"Claude and GPT models","models":["Claude Opus 5.5"]}]"#;
        let good = GOOD_PROFILE.replace(
            r#""multi_vendor":false}"#,
            &format!(r#""multi_vendor":false,{pools}}}"#),
        );
        let parsed = load_native_catalog(&catalog(&good)).unwrap();
        assert_eq!(parsed.profiles.len(), 1);
        let bad = GOOD_PROFILE.replace(
            r#""multi_vendor":false}"#,
            r#""multi_vendor":false,"model_pools":[{"pool":"gemini"}]}"#,
        );
        refusal(
            &catalog(&bad),
            "records_missing_field",
            "Embedded asset is missing a required field.",
        );
        // The shipped table validates too.
        let catalog = native_catalog().unwrap();
        let agy = catalog
            .profiles
            .iter()
            .find(|row| {
                matches!(row, JsonValue::Object(map) if map.get("runtime_id") == Some(&JsonValue::String("google.agy".into())))
            })
            .expect("shipped agy profile");
        let JsonValue::Object(map) = agy else {
            panic!("agy profile is not an object");
        };
        assert!(matches!(map.get("model_pools"), Some(JsonValue::Array(rows)) if rows.len() == 2));
    }

    #[test]
    fn unknown_sign_in_access_refused() {
        let bad = GOOD_PROFILE.replace(r#""sign_in_access":"none""#, r#""sign_in_access":"other""#);
        refusal(
            &catalog(&bad),
            "records_invalid_value",
            "Embedded asset field has an invalid value.",
        );
    }

    #[test]
    fn duplicate_runtime_row_refused() {
        let second = GOOD_PROFILE.replace(r#""mode":"a""#, r#""mode":"b""#);
        refusal(
            &catalog(&format!("{GOOD_PROFILE},{second}")),
            "records_duplicate_id",
            "Embedded asset contains a duplicate identity.",
        );
    }

    #[test]
    fn duplicate_capability_refused() {
        let bad = GOOD_PROFILE.replace(
            r#""executable_template":"install:a""#,
            r#""capabilities":["send_turn","send_turn"],"executable_template":"install:a""#,
        );
        refusal(
            &catalog(&bad),
            "records_duplicate_id",
            "Embedded asset contains a duplicate identity.",
        );
    }

    #[test]
    fn codex_row_validates() {
        let catalog = native_catalog().unwrap();
        let mut found = false;
        for row in &catalog.profiles {
            if let JsonValue::Object(map) = row
                && map.get("runtime_id") == Some(&JsonValue::String("openai.codex".into()))
            {
                found = true;
            }
        }
        assert!(found);
    }

    #[test]
    fn every_shipped_runtime_row_validates() {
        let catalog = native_catalog().unwrap();
        assert!(!catalog.profiles.is_empty());
        for row in catalog.profiles.iter().chain(catalog.postures.iter()) {
            let JsonValue::Object(map) = row else {
                panic!("shipped catalog row is not an object");
            };
            assert!(
                matches!(map.get("runtime_id"), Some(JsonValue::String(_))),
                "shipped catalog row has no runtime_id"
            );
        }
        let text = include_str!("../../../../assets/runtimes/runtime_records.json");
        let broken = text.replace(r#""openai.codex""#, r#""BAD""#);
        assert!(load_native_catalog(&broken).is_err());
    }

    #[test]
    fn prepare_keys_load_through_catalog_loader() {
        let prepared = GOOD_PROFILE.replace(
            r#""prompt_input_route":"stdin""#,
            r#""prompt_input_route":"stdin","env_file":"/auth/.env","writable_home":"/second-home","model_config":{"format":"json","destination":"/work/models.json","inline":"canary-model-inline-rt9c-f2"}"#,
        );
        let parsed = load_native_catalog(&catalog(&prepared)).unwrap();
        assert_eq!(parsed.profiles.len(), 1);
        let JsonValue::Object(row) = &parsed.profiles[0] else {
            panic!("loaded profile is not an object");
        };
        assert_eq!(
            row.get("env_file"),
            Some(&JsonValue::String("/auth/.env".into()))
        );
        assert_eq!(
            row.get("writable_home"),
            Some(&JsonValue::String("/second-home".into()))
        );
        let Some(JsonValue::Object(config)) = row.get("model_config") else {
            panic!("loaded model_config is not an object");
        };
        assert_eq!(
            config.get("destination"),
            Some(&JsonValue::String("/work/models.json".into()))
        );
    }

    #[test]
    fn prepare_keys_malformed_refused_through_catalog_loader() {
        for bad in [
            GOOD_PROFILE.replace(
                r#""prompt_input_route":"stdin""#,
                r#""prompt_input_route":"stdin","env_file":"relative/.env""#,
            ),
            GOOD_PROFILE.replace(
                r#""prompt_input_route":"stdin""#,
                r#""prompt_input_route":"stdin","writable_home":true"#,
            ),
            GOOD_PROFILE.replace(
                r#""prompt_input_route":"stdin""#,
                r#""prompt_input_route":"stdin","model_config":{"format":"yaml","destination":"/work/models.json","inline":"x"}"#,
            ),
        ] {
            assert!(
                load_native_catalog(&catalog(&bad)).is_err(),
                "malformed prepare key is refused: {bad}"
            );
        }
    }

    #[test]
    fn argv_prompt_template_route_validates() {
        let routed = GOOD_PROFILE.replace(
            r#""prompt_input_route":"stdin""#,
            r#""prompt_input_route":"argv-prompt-template""#,
        );
        let parsed = load_native_catalog(&catalog(&routed)).unwrap();
        assert_eq!(parsed.profiles.len(), 1);
        let bad = GOOD_PROFILE.replace(
            r#""prompt_input_route":"stdin""#,
            r#""prompt_input_route":"other""#,
        );
        refusal(
            &catalog(&bad),
            "records_invalid_value",
            "Embedded asset field has an invalid value.",
        );
    }
}
