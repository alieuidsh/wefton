//! (usage capture is proven through the fake-ACP transport in
//! crates/wefton/tests/it/acp_g14_usage_models_acceptance.rs)

#[test]
fn discover_models_from_session_or_static() {
    use wefton_transports::acp_manifest::{discovered_models, embedded_manifests};
    let copilot = embedded_manifests()
        .into_iter()
        .find(|m| m.id == "github.copilot")
        .unwrap();
    // No discover mode declared on embedded manifests: session list wins
    // when present, otherwise the list is empty (never invented).
    assert_eq!(
        discovered_models(&copilot, &["m-a".to_string(), "m-b".to_string()]),
        vec!["m-a".to_string(), "m-b".to_string()]
    );
    assert!(discovered_models(&copilot, &[]).is_empty());
}

#[test]
fn discover_models_none_kind_returns_no_models() {
    use wefton_transports::acp_manifest::{discovered_models, embedded_manifests};
    let mut copilot = embedded_manifests()
        .into_iter()
        .find(|m| m.id == "github.copilot")
        .unwrap();
    copilot.models.kind = "none".into();
    copilot.models.key = None;
    assert!(discovered_models(&copilot, &["m-a".to_string()]).is_empty());
}

#[test]
fn discovery_modes_and_unadvertised_refusal() {
    use wefton_transports::acp_manifest::{
        discovered_models, embedded_manifests, refuse_unadvertised_model,
    };
    let mut copilot = embedded_manifests()
        .into_iter()
        .find(|m| m.id == "github.copilot")
        .unwrap();
    assert_eq!(discovered_models(&copilot, &["m-a".into()]), ["m-a"]);
    copilot.models.discover = "static".into();
    copilot.models.ids = vec!["s-1".into(), "s-1".into()];
    assert_eq!(discovered_models(&copilot, &[]), ["s-1"]);
    copilot.models.discover = "parser".into();
    assert_eq!(
        discovered_models(&copilot, &["p-1".into(), "".into(), "p-2".into()]),
        ["p-1", "p-2"]
    );
    let advertised = vec!["m-a".to_string(), "m-b".to_string()];
    assert_eq!(
        refuse_unadvertised_model(&copilot, Some("m-a"), &advertised),
        None
    );
    assert_eq!(
        refuse_unadvertised_model(&copilot, Some("m-c"), &advertised),
        Some("runtime_model_id_unconfirmed")
    );
}

#[test]
fn quota_state_never_zero() {
    use wefton_transports::acp_manifest::{embedded_manifests, quota_state};
    // Manifests without quota sources are unsupported (never 0); Codex
    // declares a quota source and is reported.
    for m in embedded_manifests() {
        let want = if m.usage.quota.is_empty() {
            "unsupported"
        } else {
            "reported"
        };
        assert_eq!(quota_state(&m), want, "{}", m.id);
    }
}

#[test]
fn effort_display_varies_note() {
    use wefton_transports::acp_manifest::{effort_display, embedded_manifests};
    let copilot = embedded_manifests()
        .into_iter()
        .find(|m| m.id == "github.copilot")
        .unwrap();
    let (en, zh) = effort_display(&copilot, Some("high"));
    assert!(en.contains("high"), "{en}");
    assert!(en.contains("model effects vary by runtime"), "{en}");
    assert!(zh.contains("依 runtime 而異"), "{zh}");
    let (en, _) = effort_display(&copilot, None);
    assert!(en.contains("runtime default"), "{en}");
}

#[test]
fn version_pattern_extracts_selected_capture() {
    use wefton_transports::acp_manifest::extract_version;
    // Reviewer case: pattern selects the demo version, not the first one.
    assert_eq!(
        extract_version(r"demo-acp (\d+\.\d+\.\d+)", "helper 2.0.0 demo-acp 0.0.1").as_deref(),
        Some("0.0.1")
    );
    assert_eq!(
        extract_version(r"^v?(\d+\.\d+\.\d+)", "v1.2.3").as_deref(),
        Some("1.2.3")
    );
    // No match refuses (None), it does not fall back to another token.
    assert_eq!(extract_version(r"demo-acp (\d+)", "helper 2.0.0"), None);
}
