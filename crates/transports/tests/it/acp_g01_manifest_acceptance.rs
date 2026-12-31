//! ACCEPTANCE:
//!
//! Row 1: the six embedded manifests load, the shim converts them to the
//! exact base profiles, and every validation rule reports its fixed
//! (reason, field) pair.

use wefton_transports::acp_manifest::{
    LaunchValues, ManifestSource, check_choice, check_choice_live, effective_effort_levels,
    embedded_manifests, launch_for, launch_for_live, manifest_for, parse_manifest, parse_manifests,
    profile_from_manifest,
};
use wefton_transports::acp_profiles::{load_profiles, profile_for};

const BASE_JSON: &str = include_str!("fixtures/acp_profiles_base.json");

const FULL_IDS: [(&str, &str); 6] = [
    ("openai.codex", "codex"),
    ("meta.muse", "muse"),
    ("github.copilot", "copilot"),
    ("google.agy", "agy"),
    ("xai.grok", "grok"),
    ("pi.pi", "pi"),
];

fn valid_manifest() -> serde_json::Value {
    wefton_contracts::runtime_start::acp_profiles()[0].clone()
}

fn valid_community() -> serde_json::Value {
    let mut manifest = valid_manifest();
    manifest["tier"] = "community".into();
    manifest["id"] = "unverified.test-1".into();
    manifest["legacy_ids"] = serde_json::json!(["test-1"]);
    manifest["agent_names"] = serde_json::json!(["test-1-acp"]);
    manifest["launch"]["env"] = serde_json::json!({});
    manifest["launch"]["protocol_id"] = serde_json::Value::Null;
    manifest["limits"] = serde_json::json!({"allow_network": false, "allow_host_exec": false});
    manifest["terms"] = serde_json::Value::Null;
    // Community in_place requires a declared dir (object form).
    manifest["login"]["linux"] =
        serde_json::json!({"mode": "in_place", "dir": "~/.test-1", "env": {}});
    manifest["login"]["windows"] =
        serde_json::json!({"mode": "in_place", "dir": "~/.test-1", "env": {}});
    manifest
}

fn check(text: &str, source: ManifestSource) -> (String, String) {
    match parse_manifest(text, source) {
        Ok(_) => panic!("invalid manifest was accepted: {text}"),
        Err(error) => (error.reason.to_owned(), error.field),
    }
}

#[test]
fn embedded_manifests_match_base_profiles() {
    let manifests = embedded_manifests();
    assert_eq!(manifests.len(), 6);
    let base = load_profiles(BASE_JSON).expect("base fixture must load");
    assert_eq!(base.len(), 6);
    for (full, short) in FULL_IDS {
        let manifest = manifest_for(full).unwrap_or_else(|| panic!("{full} missing"));
        assert_eq!(manifest.id, full);
        let converted = profile_from_manifest(&manifest).unwrap_or_else(|e| panic!("{full}: {e}"));
        let expected = base
            .iter()
            .find(|p| p.id == short)
            .unwrap_or_else(|| panic!("{short} missing from base"));
        assert_eq!(&converted, expected, "profile mismatch for {full}");
        assert_eq!(
            &profile_for(short).unwrap(),
            expected,
            "shim profile_for mismatch for {short}"
        );
    }
}

#[test]
fn legacy_and_full_ids_find_the_same_manifest() {
    assert_eq!(manifest_for("meta.muse"), manifest_for("muse"));
    assert_eq!(manifest_for("openai.codex"), manifest_for("codex"));
    assert_eq!(manifest_for("google.agy"), manifest_for("agy"));
    assert_eq!(manifest_for("google.agy"), manifest_for("community.agy"));
    assert!(manifest_for("unknown").is_none());
}

#[test]
fn tier_source_mismatch_is_rejected() {
    let community = valid_community();
    assert_eq!(
        check(&community.to_string(), ManifestSource::Embedded),
        ("tier_source_mismatch".to_owned(), "tier".to_owned())
    );
    let verified = valid_manifest();
    assert_eq!(
        check(&verified.to_string(), ManifestSource::DataDir),
        ("tier_source_mismatch".to_owned(), "tier".to_owned())
    );
}

#[test]
fn bad_schema_is_rejected() {
    let mut manifest = valid_manifest();
    manifest["schema"] = 2.into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("bad_schema".to_owned(), "schema".to_owned())
    );
}

#[test]
fn bad_ids_are_rejected() {
    let mut manifest = valid_manifest();
    manifest["id"] = "Bad id!".into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("bad_id".to_owned(), "id".to_owned())
    );
    let mut community = valid_community();
    community["id"] = "community.agy".into();
    assert_eq!(
        check(&community.to_string(), ManifestSource::DataDir),
        ("bad_id".to_owned(), "id".to_owned())
    );
}

#[test]
fn duplicate_ids_are_rejected() {
    let manifest = valid_manifest();
    let pair = serde_json::Value::Array(vec![manifest.clone(), manifest]);
    assert_eq!(
        check_pair(&pair),
        ("duplicate_id".to_owned(), "id".to_owned())
    );
    let mut other = valid_manifest();
    other["id"] = "openai.other".into();
    other["agent_names"] = serde_json::json!(["other-acp"]);
    let pair = serde_json::Value::Array(vec![valid_manifest(), other]);
    assert_eq!(
        check_pair(&pair),
        ("duplicate_id".to_owned(), "legacy_ids".to_owned())
    );
    let mut third = valid_manifest();
    third["id"] = "openai.third".into();
    third["legacy_ids"] = serde_json::json!(["third"]);
    let pair = serde_json::Value::Array(vec![valid_manifest(), third]);
    assert_eq!(
        check_pair(&pair),
        ("duplicate_id".to_owned(), "agent_names".to_owned())
    );
}

fn check_pair(pair: &serde_json::Value) -> (String, String) {
    match parse_manifests(&pair.to_string(), ManifestSource::Embedded) {
        Ok(_) => panic!("duplicate manifests were accepted"),
        Err(error) => (error.reason.to_owned(), error.field),
    }
}

#[test]
fn planning_mode_args_are_rejected() {
    let mut manifest = valid_manifest();
    manifest["launch"]["args"] = serde_json::json!(["--mode", "plan"]);
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("planning_mode".to_owned(), "launch.args".to_owned())
    );
}

#[test]
fn unknown_placeholders_are_rejected() {
    let mut manifest = valid_manifest();
    manifest["launch"]["args"] = serde_json::json!(["{bogus}"]);
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        (
            "acp_manifest_placeholder_unresolved".to_owned(),
            "launch.args[0]".to_owned()
        )
    );
    let mut manifest = valid_manifest();
    manifest["launch"]["env"] = serde_json::json!({"KEY": "value-{bogus}"});
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        (
            "acp_manifest_placeholder_unresolved".to_owned(),
            "launch.env.KEY".to_owned()
        )
    );
    let mut manifest = valid_manifest();
    manifest["instructions"] = serde_json::json!("note with {bogus} placeholder");
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("bad_placeholder".to_owned(), "instructions".to_owned())
    );
    let mut manifest = valid_manifest();
    manifest["login"]["hint"] = serde_json::json!("hint with {bogus}");
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("bad_placeholder".to_owned(), "login.hint".to_owned())
    );
    let mut manifest = valid_manifest();
    manifest["launch"]["args"] = serde_json::json!(["reasoning_effort=<tier>"]);
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        (
            "acp_manifest_placeholder_unresolved".to_owned(),
            "launch.args[0]".to_owned()
        )
    );
    let mut community = valid_community();
    community["launch"]["args"] = serde_json::json!(["--uid={uid}"]);
    assert_eq!(
        check(&community.to_string(), ManifestSource::DataDir),
        (
            "acp_manifest_placeholder_unresolved".to_owned(),
            "launch.args[0]".to_owned()
        )
    );
}

#[test]
fn unknown_command_placeholder_is_rejected() {
    let mut manifest = valid_manifest();
    manifest["launch"]["command"] = "{bogus}".into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("bad_placeholder".to_owned(), "launch.command".to_owned())
    );
    let mut manifest = valid_manifest();
    manifest["launch"]["command"] = "run-<installed>".into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("bad_placeholder".to_owned(), "launch.command".to_owned())
    );
}

#[test]
fn secret_looking_env_values_are_rejected() {
    let mut manifest = valid_manifest();
    manifest["launch"]["env"] = serde_json::json!({"CACHE": "sk\x2dabcdefghijklmnopqrst"});
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("secret_in_env".to_owned(), "launch.env".to_owned())
    );
}

#[test]
fn bad_version_fields_are_rejected() {
    let mut manifest = valid_manifest();
    manifest["launch"]["version"]["supported"] = "not-a-requirement".into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        (
            "bad_version_req".to_owned(),
            "launch.version.supported".to_owned()
        )
    );
    let mut manifest = valid_manifest();
    manifest["launch"]["version"]["pattern"] = "x".repeat(129).into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        (
            "version_pattern_too_long".to_owned(),
            "launch.version.pattern".to_owned()
        )
    );
}

#[test]
fn protocol_version_mismatch_is_rejected() {
    let mut manifest = valid_manifest();
    manifest["launch"]["acp_protocol_versions"] = serde_json::json!([999]);
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        (
            "protocol_version_mismatch".to_owned(),
            "launch.acp_protocol_versions".to_owned()
        )
    );
}

#[test]
fn capability_conflict_is_rejected() {
    let mut manifest = valid_manifest();
    manifest["capabilities"]["resume"] = true.into();
    manifest["session"]["resume"] = "none".into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("capability_conflict".to_owned(), "capabilities".to_owned())
    );
}

#[test]
fn community_and_attestation_rules_are_rejected() {
    let mut community = valid_community();
    community["limits"] = serde_json::json!({"allow_network": true, "allow_host_exec": false});
    assert_eq!(
        check(&community.to_string(), ManifestSource::DataDir),
        ("community_violation".to_owned(), "limits".to_owned())
    );
    let mut manifest = valid_manifest();
    manifest["terms"] = serde_json::Value::Null;
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("missing_terms".to_owned(), "terms".to_owned())
    );
    let mut community = valid_community();
    community["terms"] = "attested".into();
    assert_eq!(
        check(&community.to_string(), ManifestSource::DataDir),
        ("unexpected_terms".to_owned(), "terms".to_owned())
    );
    let mut manifest = valid_manifest();
    manifest["launch"]["protocol_id"] = serde_json::Value::Null;
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        (
            "missing_protocol_id".to_owned(),
            "launch.protocol_id".to_owned()
        )
    );
    let mut community = valid_community();
    community["launch"]["protocol_id"] = "acp/v1".into();
    assert_eq!(
        check(&community.to_string(), ManifestSource::DataDir),
        (
            "unexpected_protocol_id".to_owned(),
            "launch.protocol_id".to_owned()
        )
    );
    let mut manifest = valid_manifest();
    manifest["verified"] = "yes".into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("unexpected_verified".to_owned(), "verified".to_owned())
    );
}

#[test]
fn strict_shape_is_rejected() {
    let mut manifest = valid_manifest();
    manifest["extra"] = true.into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("unknown_field".to_owned(), "extra".to_owned())
    );
    let mut manifest = valid_manifest();
    manifest.as_object_mut().unwrap().remove("id");
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("missing_field".to_owned(), "id".to_owned())
    );
}

#[test]
fn version_strict_defaults_to_false_and_rejects_a_non_bool() {
    let manifest = valid_manifest();
    let parsed = parse_manifest(&manifest.to_string(), ManifestSource::Embedded).unwrap();
    assert!(!parsed.launch.version.strict);
    let mut manifest = valid_manifest();
    manifest["launch"]["version"]["strict"] = true.into();
    let parsed = parse_manifest(&manifest.to_string(), ManifestSource::Embedded).unwrap();
    assert!(parsed.launch.version.strict);
    let mut manifest = valid_manifest();
    manifest["launch"]["version"]["strict"] = "yes".into();
    assert_eq!(
        check(&manifest.to_string(), ManifestSource::Embedded),
        ("bad_type".to_owned(), "launch.version.strict".to_owned())
    );
}

#[test]
fn strict_version_rules_match_the_real_first_lines() {
    use wefton_transports::acp_manifest::extract_version;
    // The real `--version` first lines.
    let grok = manifest_for("xai.grok").unwrap();
    assert!(grok.launch.version.strict);
    assert_eq!(
        extract_version(
            &grok.launch.version.pattern,
            "grok 2.0.21 (87734434fd21, public 1.0.112) [unified]"
        )
        .as_deref(),
        Some("2.0.21")
    );
    assert_eq!(extract_version(&grok.launch.version.pattern, "grok"), None);
    let copilot = manifest_for("github.copilot").unwrap();
    assert!(copilot.launch.version.strict);
    assert_eq!(
        extract_version(
            &copilot.launch.version.pattern,
            "GitHub Copilot CLI 1.0.127."
        )
        .as_deref(),
        Some("1.0.127")
    );
    assert_eq!(
        extract_version(&copilot.launch.version.pattern, "copilot 1.0.127"),
        None
    );
    for id in ["openai.codex", "meta.muse", "google.agy", "pi.pi"] {
        assert!(
            !manifest_for(id).unwrap().launch.version.strict,
            "{id} keeps the legacy token"
        );
    }
}

#[test]
fn manifest_errors_are_bilingual() {
    let error = parse_manifest("{}", ManifestSource::Embedded).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("missing_field"), "{text}");
    assert!(text.contains("缺少"), "{text}");
    let mut manifest = valid_manifest();
    manifest["schema"] = 2.into();
    let error = parse_manifest(&manifest.to_string(), ManifestSource::Embedded).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("bad_schema"), "{text}");
    assert!(text.contains("架構"), "{text}");
}

#[test]
fn live_effort_list_replaces_the_profile_names() {
    // One function at open and at a turn alike. A non-empty
    // live list replaces the profile's names; the profile counts
    // only while there is no list.
    let profile = ["low".to_owned(), "high".to_owned()];
    let empty: Vec<String> = Vec::new();
    assert_eq!(effective_effort_levels(&profile, &empty), &profile);
    let live = ["turbo".to_owned()];
    assert_eq!(effective_effort_levels(&profile, &live), &live);

    // At open: a level the session answered is accepted, a
    // profile-only level is refused while the live list rules, and
    // the profile rules again with no list.
    let copilot = manifest_for("github.copilot").unwrap();
    assert!(copilot.effort.levels.contains(&"low".to_owned()));
    assert!(!copilot.effort.levels.contains(&"turbo".to_owned()));
    check_choice_live(&copilot, Some("auto"), Some("turbo"), &live).unwrap();
    let refused = check_choice_live(&copilot, Some("auto"), Some("low"), &live).unwrap_err();
    assert!(
        matches!(
            refused.details.get("reason"),
            Some(wefton_foundation::core_error::JsonValue::String(reason))
                if reason == "effort_not_supported"
        ),
        "{refused:?}"
    );
    check_choice(&copilot, Some("auto"), Some("low")).unwrap();
    assert!(check_choice(&copilot, Some("auto"), Some("turbo")).is_err());
    // The launch accepts the live-only level (mapping passes it
    // through: the profile has no mapping for it).
    launch_for_live(
        &copilot,
        &LaunchValues {
            effort: Some("turbo"),
            model: Some("auto"),
        },
        &live,
    )
    .unwrap();
    assert!(
        launch_for(
            &copilot,
            &LaunchValues {
                effort: Some("turbo"),
                model: Some("auto"),
            },
        )
        .is_err()
    );
    // A runtime that cannot apply effort refuses even a live level.
    let mut none = copilot.clone();
    none.effort.apply.kind = "none".into();
    assert!(check_choice_live(&none, Some("auto"), Some("turbo"), &live).is_err());
    assert!(check_choice_live(&none, Some("auto"), None, &live).is_ok());

    // The open check with the stored probe in force.
    wefton_transports::acp_driver::checked_session_launch_live(
        &copilot,
        Some("auto"),
        Some("turbo"),
        &live,
    )
    .unwrap();
    assert!(
        wefton_transports::acp_driver::checked_session_launch(
            &copilot,
            Some("auto"),
            Some("turbo")
        )
        .is_err()
    );
}

#[test]
fn community_manifest_without_sandboxed_args_key_still_parses() {
    // Stored manifests predate the sandboxed-args field: a missing key
    // behaves as null instead of failing the launch read.
    let mut manifest = valid_community();
    manifest["launch"]
        .as_object_mut()
        .expect("launch object")
        .remove("sandboxed_args");
    let parsed = parse_manifest(&manifest.to_string(), ManifestSource::DataDir)
        .expect("old manifest stays valid");
    assert_eq!(parsed.launch.sandboxed_args, None);
    assert_eq!(parsed.id, "unverified.test-1");
}

#[test]
fn restart_argument_session_launch_refuses_a_missing_effort() {
    let muse = manifest_for("meta.muse").unwrap();
    assert_eq!(muse.effort.apply.kind, "restart_arg");
    let error =
        wefton_transports::acp_driver::checked_session_launch(&muse, Some("muse-spark-1.3"), None)
            .expect_err("a session needs a level");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "effort_required".into()
        ))
    );
    assert!(
        wefton_transports::acp_driver::checked_session_launch(
            &muse,
            Some("muse-spark-1.3"),
            Some("low")
        )
        .is_ok()
    );
}
