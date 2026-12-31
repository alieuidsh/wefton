//! ACCEPTANCE:
use wefton_transports::acp_manifest::{Tier, community_warning, runtime_tier, tier_label};

#[test]
fn tier_comes_from_admission_not_id_prefix() {
    assert_eq!(
        runtime_tier("unverified.fake", Some("community")),
        Some(Tier::Community)
    );
    assert_eq!(runtime_tier("unverified.fake", None), None);
    // community.agy is a verified runtime despite its id.
    assert_eq!(
        runtime_tier("community.agy", Some("signed")),
        Some(Tier::Verified)
    );
    assert_eq!(
        runtime_tier("openai.codex", Some("signed")),
        Some(Tier::Verified)
    );
}
#[test]
fn labels_and_warning() {
    assert_eq!(tier_label(Tier::Verified), "verified");
    assert_eq!(tier_label(Tier::Community), "community");
    let (en, zh) = community_warning();
    assert!(en.contains("community / unverified"));
    assert!(zh.contains("社群／未驗證"));
}

#[test]
fn conflicting_admission_and_tier_are_rejected() {
    let id = "unverified.fake";
    for value in [None, Some("community"), Some("signed")] {
        assert_eq!(
            runtime_tier(id, value).map(tier_label),
            wefton_contracts::acp_manifest_facts::acp_runtime_tier_label(id, value)
        );
    }
}
