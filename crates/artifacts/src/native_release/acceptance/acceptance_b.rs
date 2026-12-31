use super::*;
use wefton_foundation::core_error::JsonValue;

#[test]
fn na_stage_traversal() {
    let fixture = CompositionFixture::new();
    for invalid in ["../outside", "..\\outside", "/outside", ""] {
        for (runtime, operation) in [(invalid, "op-1"), ("openai.codex", invalid)] {
            let error =
                super::super::create_staging(fixture.state.state.as_ref(), runtime, operation)
                    .expect_err("invalid segment must refuse before root lookup");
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
    }
}

#[test]
fn na_archive_escape() {
    stage_paths::exercise("executable", None);
}

#[test]
fn na_archive_reparse() {
    stage_paths::exercise("link", None);
}

#[test]
fn na_download_path_escape() {
    stage_paths::exercise("download_escape", None);
}

#[test]
fn na_stage_parent_swap() {
    stage_paths::exercise("swap", None);
}

#[test]
fn na_boundary_unsupported() {
    stage_paths::exercise("unsupported", None);
}

#[test]
fn na_inspect_assets() {
    stage_paths::exercise("success", None);
}

#[test]
fn na_unknown_format() {
    let fixture = CompositionFixture::new();
    let error = super::super::check_extraction_admission(false, true).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "native acquisition adapter is unconfirmed");
    assert_eq!(
        error.details,
        BTreeMap::from([("reason".into(), JsonValue::String("unconfirmed".into()))])
    );
    fixture.assert_no_effects();
}

#[test]
fn na_helper_absent() {
    let fixture = CompositionFixture::new();
    let error = super::super::check_extraction_admission(true, false).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "native acquisition adapter is unconfirmed");
    assert_eq!(
        error.details,
        BTreeMap::from([("reason".into(), JsonValue::String("unconfirmed".into()))])
    );
    fixture.assert_no_effects();
}

#[test]
fn na_repeat_verified_version() {
    stage_paths::exercise("repeat", None);
}

#[test]
fn na_owned_stage_collision() {
    stage_paths::exercise("collision", None);
}

#[test]
fn na_insufficient_space() {
    stage_paths::exercise("storage_full", None);
}

#[test]
fn na_maximum_bounds() {
    stage_paths::exercise("limit", None);
}

#[test]
fn na_cancelled() {
    stage_paths::exercise("cancelled", None);
}

#[test]
fn na_bound_metadata() {
    let fixture = CompositionFixture::new();
    assert_eq!(
        super::super::phase_bound_ms(super::super::AcquisitionPhase::Metadata),
        60_000
    );
    fixture.assert_no_effects();
}

#[test]
fn na_bound_download() {
    let fixture = CompositionFixture::new();
    assert_eq!(
        super::super::phase_bound_ms(super::super::AcquisitionPhase::Download),
        900_000
    );
    fixture.assert_no_effects();
}

#[test]
fn na_bound_extraction() {
    let fixture = CompositionFixture::new();
    assert_eq!(
        super::super::phase_bound_ms(super::super::AcquisitionPhase::Extraction),
        1_200_000
    );
    fixture.assert_no_effects();
}

fn provenance_fixture(fixture: &CompositionFixture) -> super::super::NativeProvenance {
    super::super::NativeProvenance {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req".into(),
        scope: fixture.execution.platform_scope.clone(),
        reason_code: "native".into(),
        runtime_id: "openai.codex".into(),
        install_id: "install".into(),
        executable_identity: "exe".into(),
        executable_digest: "digest".into(),
        asset_identities: vec![],
        source_url: "https://example.test/release".into(),
        publisher_version: "1.2.3".into(),
        acquired_at: std::time::SystemTime::UNIX_EPOCH,
        channel: "stable".into(),
        integrity: wefton_contracts::platform_policy_records::IntegrityEvidence::NotFound,
        verification_record_ref: "ver".into(),
        capability_record_ref: "cap".into(),
    }
}

fn expected_acquired_at(
    acquired_at: std::time::SystemTime,
) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match acquired_at.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => JsonValue::Number(JsonNumber::Unsigned(
            u64::try_from(duration.as_millis()).expect("representable millis"),
        )),
        Err(error) => JsonValue::Number(JsonNumber::from_i64(
            -i64::try_from(error.duration().as_millis()).expect("representable millis"),
        )),
    }
}

fn assert_provenance_fields(
    stored: &wefton_state_ports::store::StoredRecord,
    provenance: &super::super::NativeProvenance,
) {
    use wefton_foundation::core_error::JsonValue;
    let field = |name: &str| stored.fields.get(name).expect("provenance field present");
    let text = |name: &str| match field(name) {
        JsonValue::String(text) => text.clone(),
        _ => panic!("provenance field {name} is a string"),
    };
    assert_eq!(stored.version, 1);
    assert_eq!(text("install_id"), provenance.install_id);
    assert_eq!(text("executable_identity"), provenance.executable_identity);
    assert_eq!(text("executable_digest"), provenance.executable_digest);
    assert_eq!(text("source_url"), provenance.source_url);
    assert_eq!(text("publisher_version"), provenance.publisher_version);
    assert_eq!(text("channel"), provenance.channel);
    assert_eq!(
        text("verification_record_ref"),
        provenance.verification_record_ref
    );
    assert_eq!(
        text("capability_record_ref"),
        provenance.capability_record_ref
    );
    match field("scope") {
        JsonValue::Object(scope) => {
            let scope_text = |name: &str| match scope.get(name) {
                Some(JsonValue::String(text)) => text.clone(),
                _ => panic!("provenance scope field {name} is a string"),
            };
            assert_eq!(scope_text("os"), provenance.scope.os);
            assert_eq!(scope_text("user_identity"), provenance.scope.user_identity);
            assert_eq!(
                scope_text("data_dir_identity"),
                provenance.scope.data_dir_identity
            );
            match (scope.get("project_id"), &provenance.scope.project_id) {
                (Some(JsonValue::Null), None) => {}
                (Some(JsonValue::String(text)), Some(project_id)) => {
                    assert_eq!(text, project_id);
                }
                _ => panic!("provenance scope project_id round-trips"),
            }
        }
        _ => panic!("provenance scope is an object"),
    }
    match field("asset_identities") {
        JsonValue::Array(assets) => {
            let assets: Vec<String> = assets
                .iter()
                .map(|asset| match asset {
                    JsonValue::String(text) => text.clone(),
                    _ => panic!("provenance asset is a string"),
                })
                .collect();
            assert_eq!(assets, provenance.asset_identities);
        }
        _ => panic!("provenance asset_identities is an array"),
    }
    assert_eq!(
        field("acquired_at"),
        &expected_acquired_at(provenance.acquired_at)
    );
    match (&provenance.integrity, field("integrity")) {
        (
            wefton_contracts::platform_policy_records::IntegrityEvidence::NotFound,
            JsonValue::String(kind),
        ) => assert_eq!(kind, "not_found"),
        (
            wefton_contracts::platform_policy_records::IntegrityEvidence::NotPublished,
            JsonValue::String(kind),
        ) => assert_eq!(kind, "not_published"),
        (
            wefton_contracts::platform_policy_records::IntegrityEvidence::PublishedVerified(
                expected,
            ),
            JsonValue::Object(integrity),
        ) => {
            let integrity_text = |name: &str| match integrity.get(name) {
                Some(JsonValue::String(text)) => text.clone(),
                _ => panic!("provenance integrity field {name} is a string"),
            };
            assert_eq!(integrity_text("kind"), "published_verified");
            assert_eq!(integrity_text("algorithm"), expected.algorithm);
            assert_eq!(integrity_text("evidence_ref"), expected.evidence_ref);
            assert_eq!(
                integrity.get("result"),
                Some(&JsonValue::Bool(expected.result))
            );
        }
        _ => panic!("provenance integrity round-trips"),
    }
}

fn provenance_round_trip(
    fixture: &CompositionFixture,
    provenance: &super::super::NativeProvenance,
) -> String {
    use wefton_state_ports::store::StorePort;
    let provenance_ref = super::super::record_provenance(fixture.state.state.as_ref(), provenance)
        .expect("provenance round-trip writes");
    assert!(!provenance_ref.is_empty());
    let stored = fixture
        .state_peer
        .store
        .get("native-provenance", &provenance_ref)
        .expect("provenance round-trip reads")
        .expect("provenance record present");
    assert_eq!(stored.id, provenance_ref);
    assert_provenance_fields(&stored, provenance);
    provenance_ref
}

#[test]
fn na_missing_component() {
    use wefton_environment_rules::native_catalog::NativeCatalog;
    let fixture = CompositionFixture::new();
    let catalog = NativeCatalog::from_json_text(
        r#"{"profiles":[],"postures":[],"native_sources":[{"runtime_id":"openai.codex","adapter":"codex","sources":[],"prerequisites":[{"id":"tool-a","remediation":"Provide approved tool-a through setup."}]}]}"#,
    )
    .unwrap();
    let error = super::super::preflight_native_request(&catalog, "openai.codex", "x86_64", &[])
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
    let (row, architecture) = super::super::preflight_native_request(
        &catalog,
        "openai.codex",
        "x86_64",
        &["tool-a".into()],
    )
    .unwrap();
    assert_eq!(row, catalog.native_sources[0]);
    assert_eq!(architecture, "x86_64");
    fixture.assert_no_effects();
}

#[test]
fn na_policy_denied() {
    stage_paths::exercise("denied", None);
}

#[test]
fn na_auth_denied() {
    stage_paths::exercise("auth", None);
}

#[test]
fn na_provenance_writer_reader() {
    let fixture = CompositionFixture::new();
    let provenance = provenance_fixture(&fixture);
    let first = provenance_round_trip(&fixture, &provenance);
    let second = provenance_round_trip(&fixture, &provenance);
    assert_ne!(first, second);
    assert_eq!(fixture.state_peer.store.writes.load(Ordering::SeqCst), 2);
}

#[test]
fn na_evidence_writer_reader() {
    stage_paths::exercise("evidence", None);
}

#[test]
fn na_unregistered_root_collection() {
    assert_eq!(current_root_refusal(), ErrorCode::NotFound);
}

#[test]
fn na_provenance_collection_round_trip() {
    let fixture = CompositionFixture::new();
    let provenance = provenance_fixture(&fixture);
    let provenance_ref = provenance_round_trip(&fixture, &provenance);
    use wefton_state_ports::store::StorePort;
    let stored = fixture
        .state_peer
        .store
        .get("native-provenance", &provenance_ref)
        .expect("provenance record reads back")
        .expect("provenance record present");
    assert_provenance_fields(&stored, &provenance);
}

#[test]
fn na_io_error() {
    stage_paths::exercise("extract", None);
}

#[test]
fn na_offline_no_prior() {
    stage_paths::exercise("offline", None);
}

#[test]
fn na_path_length_failure() {
    stage_paths::exercise("long_path", None);
}

const PUBLISHED_SOURCE: &str = r#"{"version":"1","os":"linux","architecture":"x86_64","url":"https://example.com/a","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","checksum_url":"https://example.com/sum","format":"raw","executable":"bin/run","assets":[]}"#;

#[path = "catalog_edges.rs"]
mod catalog_edges;
