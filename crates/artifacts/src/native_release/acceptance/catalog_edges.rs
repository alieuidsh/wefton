use super::*;
fn catalog_fixture(runtime: &str, sources: &str) -> String {
    format!(
        r#"{{"profiles":[],"postures":[],"native_sources":[{{"runtime_id":"{runtime}","adapter":"codex","sources":[{sources}],"prerequisites":[]}}]}}"#
    )
}

fn assert_catalog_error(error: WeftonError, code: ErrorCode, message: &str, reason: &str) {
    assert_eq!(error.code, code);
    assert_eq!(error.message, message);
    assert_eq!(
        error.details,
        BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))])
    );
}

#[test]
fn na_source_catalog_empty() {
    use wefton_environment_rules::native_catalog::native_catalog;
    let fixture = CompositionFixture::new();
    let catalog = native_catalog().unwrap();
    assert_eq!(catalog.native_sources.len(), 0);
    let error =
        super::super::super::preflight_native_request(&catalog, "openai.codex", "x86_64", &[])
            .unwrap_err();
    assert_catalog_error(
        error,
        ErrorCode::NotFound,
        "Runtime has no native source record.",
        "native_source_missing",
    );
    fixture.assert_no_effects();
}

#[test]
fn na_source_runtime_missing() {
    use wefton_environment_rules::native_catalog::NativeCatalog;
    let fixture = CompositionFixture::new();
    let text = catalog_fixture("xai.grok", PUBLISHED_SOURCE);
    let catalog = NativeCatalog::from_json_text(&text).unwrap();
    let error =
        super::super::super::preflight_native_request(&catalog, "openai.codex", "x86_64", &[])
            .unwrap_err();
    assert_catalog_error(
        error,
        ErrorCode::NotFound,
        "Runtime has no native source record.",
        "native_source_missing",
    );
    fixture.assert_no_effects();
    let selected =
        NativeCatalog::from_json_text(&text.replace("xai.grok", "openai.codex")).unwrap();
    let (row, arch) =
        super::super::super::preflight_native_request(&selected, "openai.codex", "x86_64", &[])
            .unwrap();
    assert_eq!(row, selected.native_sources[0]);
    assert_eq!(arch, "x86_64");
    assert_eq!(row.sources.len(), 1);
    fixture.assert_no_effects();
}

#[test]
fn na_source_unusable() {
    use wefton_environment_rules::native_catalog::NativeCatalog;
    let fixture = CompositionFixture::new();
    let text = catalog_fixture("openai.codex", PUBLISHED_SOURCE);
    let catalog = NativeCatalog::from_json_text(&text).unwrap();
    assert_eq!(catalog.native_sources[0].sources.len(), 1);
    for url in [
        "not a URL",
        "http://example.com/a",
        "https://user:pass@example.com/a",
        "https://example.com:443/a",
        "https://example.com:444/a",
    ] {
        let invalid = text.replace("https://example.com/a", url);
        let error = NativeCatalog::from_json_text(&invalid).unwrap_err();
        assert_catalog_error(
            error,
            ErrorCode::InvalidInput,
            "Embedded asset field has an invalid value.",
            "records_invalid_value",
        );
        fixture.assert_no_effects();
    }
    let missing = text.replace("\"format\":\"raw\",", "");
    let error = NativeCatalog::from_json_text(&missing).unwrap_err();
    assert_catalog_error(
        error,
        ErrorCode::InvalidInput,
        "Embedded asset is missing a required field.",
        "records_missing_field",
    );
    let empty = NativeCatalog::from_json_text(&catalog_fixture("openai.codex", "")).unwrap();
    let (row, arch) =
        super::super::super::preflight_native_request(&empty, "openai.codex", "x86_64", &[])
            .unwrap();
    assert_eq!(row, empty.native_sources[0]);
    assert!(row.sources.is_empty());
    assert_eq!(arch, "x86_64");
    fixture.assert_no_effects();
}

#[test]
fn preflight_observation_edge_cases() {
    use wefton_environment_rules::native_catalog::NativeCatalog;
    let fixture = CompositionFixture::new();
    let text = r#"{"profiles":[],"postures":[],"native_sources":[{"runtime_id":"openai.codex","adapter":"codex","sources":[],"prerequisites":[{"id":"tool-a","remediation":"Provide approved tool-a through setup."}]}]}"#;
    let catalog = NativeCatalog::from_json_text(text).unwrap();
    for observations in [
        vec![],
        vec!["".into()],
        vec!["   ".into()],
        vec!["unknown".into()],
        vec!["非ascii".into()],
    ] {
        let error = super::super::super::preflight_native_request(
            &catalog,
            "openai.codex",
            "x86_64",
            &observations,
        )
        .unwrap_err();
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
                    JsonValue::Array(vec![JsonValue::String(
                        "Provide approved tool-a through setup.".into()
                    )])
                ),
            ])
        );
        fixture.assert_no_effects();
    }
    let observations = ["tool-a".into(), "tool-a".into(), "unknown".into()];
    let (row, architecture) = super::super::super::preflight_native_request(
        &catalog,
        "openai.codex",
        "x86_64",
        &observations,
    )
    .unwrap();
    assert_eq!(row, catalog.native_sources[0]);
    assert_eq!(architecture, "x86_64");
    fixture.assert_no_effects();
}

#[test]
fn preflight_runtime_id_edge_cases() {
    use wefton_environment_rules::native_catalog::NativeCatalog;
    let fixture = CompositionFixture::new();
    let catalog =
        NativeCatalog::from_json_text(&catalog_fixture("openai.codex", PUBLISHED_SOURCE)).unwrap();
    for runtime in ["", "   ", "unknown.runtime", "非ascii", "0", "-1"] {
        let error = super::super::super::preflight_native_request(&catalog, runtime, "x86_64", &[])
            .unwrap_err();
        assert_catalog_error(
            error,
            ErrorCode::NotFound,
            "Runtime has no native source record.",
            "native_source_missing",
        );
        fixture.assert_no_effects();
    }
    let (row, architecture) =
        super::super::super::preflight_native_request(&catalog, "openai.codex", "x86_64", &[])
            .unwrap();
    assert_eq!(row, catalog.native_sources[0]);
    assert_eq!(architecture, "x86_64");
    let mut unknown = catalog.clone();
    unknown.native_sources[0].runtime_id = "xai.grok".into();
    let error =
        super::super::super::preflight_native_request(&unknown, "openai.codex", "x86_64", &[])
            .unwrap_err();
    assert_catalog_error(
        error,
        ErrorCode::NotFound,
        "Runtime has no native source record.",
        "native_source_missing",
    );
    let mut duplicate = catalog.clone();
    duplicate
        .native_sources
        .push(catalog.native_sources[0].clone());
    let (row, _) =
        super::super::super::preflight_native_request(&duplicate, "openai.codex", "x86_64", &[])
            .unwrap();
    assert_eq!(row, catalog.native_sources[0]);
    fixture.assert_no_effects();
}

#[test]
fn staging_segment_edge_cases() {
    let fixture = CompositionFixture::new();
    for (runtime, operation) in [("   ", "op-1"), ("openai.codex", "   ")] {
        let error =
            super::super::super::create_staging(fixture.state.state.as_ref(), runtime, operation)
                .expect_err("whitespace segment must refuse before lookup");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.message, "staging path must stay under the owned root");
        assert_eq!(
            error.details,
            BTreeMap::from([(
                "reason".into(),
                JsonValue::String("native_stage_path_invalid".into())
            )])
        );
        fixture.assert_no_effects();
    }

    let owned_root = std::path::PathBuf::from(if cfg!(windows) {
        "C:/synthetic/root/owned"
    } else {
        "/synthetic/root/owned"
    });
    super::super::super::register_native_owned_root(fixture.state.state.as_ref(), &owned_root)
        .expect("owner registration writes");
    use wefton_state_ports::store::StorePort;
    let registered = fixture
        .state_peer
        .store
        .get("native-runtimes", "owned_root")
        .expect("registration reads back")
        .expect("owned_root record present");
    assert_eq!(
        registered.fields.get("path"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            owned_root.to_string_lossy().into_owned()
        ))
    );
    for (runtime, operation) in [
        ("非ascii", "op-1"),
        ("openai.codex", "非ascii"),
        ("unknown.runtime", "op-1"),
        ("openai.codex", "op-1"),
    ] {
        super::super::super::create_staging(fixture.state.state.as_ref(), runtime, operation)
            .expect("valid segments stage under the registered root");
    }
    assert_eq!(fixture.state_peer.store.writes.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.state_peer.store.reads.load(Ordering::SeqCst), 5);
    assert_eq!(
        fixture
            .state_peer
            .filesystem_requests
            .load(Ordering::SeqCst),
        10
    );
    assert_eq!(
        fixture.state_peer.filesystem.calls.load(Ordering::SeqCst),
        14
    );
    assert_eq!(fixture.fs_peer.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn assembly_scope_edge_cases() {
    let mut fixture = CompositionFixture::new();
    for (identity, project) in [
        ("", None),
        ("   ", Some("project")),
        ("unknown", Some("project")),
        ("非ascii", Some("project")),
    ] {
        fixture.execution.platform_scope.user_identity = identity.into();
        fixture.execution.platform_scope.project_id = project.map(str::to_owned);
        let provider = fixture.assembled();
        assert_eq!(
            provider.execution.platform_scope,
            fixture.execution.platform_scope
        );
        assert_eq!(provider.canonical_root, "/synthetic/root");
        fixture.assert_no_effects();
    }
}

#[test]
fn catalog_source_edge_cases() {
    use wefton_environment_rules::native_catalog::NativeCatalog;
    let fixture = CompositionFixture::new();
    let text = catalog_fixture("openai.codex", PUBLISHED_SOURCE);
    let cases = [
        (
            text.replace(&format!("[{PUBLISHED_SOURCE}]"), "0"),
            "records_wrong_type",
            "Embedded asset field has the wrong type.",
        ),
        (
            text.replace(&format!("[{PUBLISHED_SOURCE}]"), "-1"),
            "records_wrong_type",
            "Embedded asset field has the wrong type.",
        ),
        (
            text.replace("\"os\":\"linux\"", "\"os\":\"unknown\""),
            "records_invalid_value",
            "Embedded asset field has an invalid value.",
        ),
        (
            text.replace("https://example.com/a", ""),
            "records_invalid_value",
            "Embedded asset field has an invalid value.",
        ),
        (
            text.replace("https://example.com/a", "   "),
            "records_invalid_value",
            "Embedded asset field has an invalid value.",
        ),
        (
            text.replace("https://example.com/a", "https://example.com/非ascii"),
            "records_invalid_value",
            "Embedded asset field has an invalid value.",
        ),
        (
            text.replace("\"url\":\"https://example.com/a\",", ""),
            "records_missing_field",
            "Embedded asset is missing a required field.",
        ),
        (
            text.replace("\"url\":\"https://example.com/a\"", "\"url\":null"),
            "records_wrong_type",
            "Embedded asset field has the wrong type.",
        ),
        (
            text.replace("\"format\":\"raw\"", "\"extra\":true,\"format\":\"raw\""),
            "records_unknown_key",
            "Embedded asset contains an unknown key.",
        ),
        (
            catalog_fixture(
                "openai.codex",
                &format!("{PUBLISHED_SOURCE},{PUBLISHED_SOURCE}"),
            ),
            "records_duplicate_id",
            "Embedded asset contains a duplicate identity.",
        ),
    ];
    for (input, reason, message) in cases {
        let error = NativeCatalog::from_json_text(&input).unwrap_err();
        assert_catalog_error(error, ErrorCode::InvalidInput, message, reason);
        fixture.assert_no_effects();
    }
    let empty = NativeCatalog::from_json_text(&catalog_fixture("openai.codex", "")).unwrap();
    assert_eq!(empty.native_sources[0].sources.len(), 0);
    let valid = NativeCatalog::from_json_text(&text).unwrap();
    assert_eq!(valid.native_sources[0].sources.len(), 1);
    fixture.assert_no_effects();
}

#[test]
fn adapter_runtime_id_edge_cases() {
    let fixture = CompositionFixture::new();
    let adapter: std::sync::Arc<dyn super::super::super::AcquisitionAdapter> = fixture.assembled();
    for runtime in ["", "   ", "unknown.runtime", "非ascii"] {
        let error = match super::super::super::adapter_for(std::slice::from_ref(&adapter), runtime)
        {
            Ok(_) => panic!("unknown runtime must not select the adapter"),
            Err(error) => error,
        };
        assert_catalog_error(
            error,
            ErrorCode::Unsupported,
            "native acquisition adapter is unconfirmed",
            "unconfirmed",
        );
        fixture.assert_no_effects();
    }
    let error = match super::super::super::adapter_for(&[], "openai.codex") {
        Ok(_) => panic!("an empty adapter list cannot select an adapter"),
        Err(error) => error,
    };
    assert_catalog_error(
        error,
        ErrorCode::Unsupported,
        "native acquisition adapter is unconfirmed",
        "unconfirmed",
    );
    fixture.assert_no_effects();
    let selected = super::super::super::adapter_for(std::slice::from_ref(&adapter), "openai.codex")
        .unwrap_or_else(|_| panic!("matching adapter must be selected"));
    assert!(std::sync::Arc::ptr_eq(&selected, &adapter));
    fixture.assert_no_effects();
}

#[test]
fn provenance_input_edge_cases() {
    let fixture = CompositionFixture::new();
    let base = provenance_fixture(&fixture);
    let mut cases = Vec::new();
    for id in ["", "   ", "unknown", "非ascii"] {
        let mut item = base.clone();
        item.install_id = id.into();
        cases.push(item);
    }
    let mut absent_project = base.clone();
    absent_project.scope.project_id = None;
    cases.push(absent_project);
    let mut duplicate_assets = base.clone();
    duplicate_assets.asset_identities = vec!["asset".into(), "asset".into()];
    cases.push(duplicate_assets);
    let mut earlier = base.clone();
    earlier.acquired_at = std::time::SystemTime::UNIX_EPOCH - std::time::Duration::from_secs(1);
    cases.push(earlier);
    cases.push(base);
    let mut refs = std::collections::HashSet::new();
    for provenance in &cases {
        let provenance_ref = provenance_round_trip(&fixture, provenance);
        assert!(refs.insert(provenance_ref));
    }
    assert_eq!(
        fixture.state_peer.store.writes.load(Ordering::SeqCst),
        cases.len()
    );
}

fn catalog_at_size(size: usize) -> String {
    let text = catalog_fixture("openai.codex", PUBLISHED_SOURCE);
    let padded_source = format!("{}{PUBLISHED_SOURCE}", " ".repeat(size - text.len()));
    text.replacen(PUBLISHED_SOURCE, &padded_source, 1)
}

fn decoded_catalog_at_size(size: usize) -> wefton_environment_rules::native_catalog::NativeCatalog {
    use wefton_environment_rules::native_catalog::NativeCatalog;
    let fixture = CompositionFixture::new();
    let text = catalog_at_size(size);
    assert_eq!(text.len(), size);
    let catalog = NativeCatalog::from_json_text(&text).unwrap();
    let expected =
        NativeCatalog::from_json_text(&catalog_fixture("openai.codex", PUBLISHED_SOURCE)).unwrap();
    assert_eq!(catalog, expected);
    fixture.assert_no_effects();
    catalog
}

#[test]
fn catalog_size_below_bound() {
    assert_eq!(decoded_catalog_at_size(262_143).native_sources.len(), 1);
}

#[test]
fn catalog_size_at_bound() {
    assert_eq!(decoded_catalog_at_size(262_144).native_sources.len(), 1);
}

#[test]
fn catalog_size_above_bound() {
    use wefton_environment_rules::native_catalog::NativeCatalog;
    let fixture = CompositionFixture::new();
    let text = catalog_at_size(262_145);
    assert_eq!(text.len(), 262_145);
    let error = NativeCatalog::from_json_text(&text).unwrap_err();
    assert_catalog_error(
        error,
        ErrorCode::InvalidInput,
        "Embedded asset exceeds 262144 bytes.",
        "records_too_large",
    );
    fixture.assert_no_effects();
}

fn provenance_at_duration(duration: std::time::Duration) -> Option<WeftonError> {
    let timestamp = std::time::UNIX_EPOCH.checked_add(duration);
    let Some(timestamp) = timestamp else {
        assert_eq!(std::time::UNIX_EPOCH.checked_add(duration), None);
        return None;
    };
    let fixture = CompositionFixture::new();
    let mut provenance = provenance_fixture(&fixture);
    provenance.acquired_at = timestamp;
    match super::super::super::record_provenance(fixture.state.state.as_ref(), &provenance) {
        Ok(provenance_ref) => {
            use wefton_state_ports::store::StorePort;
            let stored = fixture
                .state_peer
                .store
                .get("native-provenance", &provenance_ref)
                .expect("provenance record reads back")
                .expect("provenance record present");
            assert_eq!(stored.id, provenance_ref);
            assert_provenance_fields(&stored, &provenance);
            None
        }
        Err(error) => Some(error),
    }
}

#[test]
fn provenance_time_representable_control() {
    assert!(
        provenance_at_duration(std::time::Duration::from_secs(1)).is_none(),
        "one second after the epoch round-trips"
    );
}

#[test]
fn provenance_time_below_bound() {
    if provenance_at_duration(std::time::Duration::from_millis(u64::MAX - 1)).is_some() {
        panic!("below-bound timestamp must round-trip");
    }
}

#[test]
fn provenance_time_at_bound() {
    if provenance_at_duration(std::time::Duration::from_millis(u64::MAX)).is_some() {
        panic!("at-bound timestamp must round-trip");
    }
}

#[test]
fn provenance_time_above_bound() {
    let seconds = u64::MAX / 1_000;
    let nanoseconds = ((u64::MAX % 1_000 + 1) * 1_000_000) as u32;
    let Some(error) = provenance_at_duration(std::time::Duration::new(seconds, nanoseconds)) else {
        return;
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_catalog_error(
        error,
        ErrorCode::InvalidInput,
        "acquisition time is outside the supported range",
        "native_acquired_at_invalid",
    );
}

#[test]
fn catalog_missing_checksum_url() {
    use wefton_environment_rules::native_catalog::NativeCatalog;
    let fixture = CompositionFixture::new();
    let text = catalog_fixture("openai.codex", PUBLISHED_SOURCE);
    let missing = text.replace("\"checksum_url\":\"https://example.com/sum\",", "");
    let error = NativeCatalog::from_json_text(&missing).unwrap_err();
    assert_catalog_error(
        error,
        ErrorCode::InvalidInput,
        "Embedded asset is missing a required field.",
        "records_missing_field",
    );
    let control = NativeCatalog::from_json_text(&text).unwrap();
    assert_eq!(control.native_sources.len(), 1);
    fixture.assert_no_effects();
}
