use std::time::{Duration, UNIX_EPOCH};

use wefton_feature_ports::model_choice::{Tier, TierConfidence, TierEvidence, TierEvidenceSource};
use wefton_model_rules::model_policy::CatalogEntry;
use wefton_models::models_catalog::*;

fn row(cli: &str, model: &str, cli_id: &str) -> CatalogEntry {
    CatalogEntry {
        cli: cli.to_string(),
        model: model.to_string(),
        efforts: vec!["low".to_string()],
        cli_id: Some(cli_id.to_string()),
        price: None,
        effort_multipliers: None,
        tier_evidence: None,
        tier_override: None,
        available: None,
        discovery_source: None,
        raw_ids: Vec::new(),
        tier_provenance: None,
        price_provenance: None,
        usage_provenance: None,
        research_state: None,
        alias_for: None,
        probed_at: None,
        probed_binary_hash: None,
        probed_sign_in: None,
    }
}

fn evidence(version: &str) -> TierEvidence {
    TierEvidence {
        tier: Tier::Working,
        source: TierEvidenceSource::Registry,
        source_ref: "registry".to_string(),
        observed_at: UNIX_EPOCH + Duration::from_millis(1),
        revised_at: UNIX_EPOCH + Duration::from_millis(2),
        rule: "fixture".to_string(),
        version: version.to_string(),
        confidence: TierConfidence::Curated,
    }
}

fn with_evidence(mut entry: CatalogEntry, version: &str) -> CatalogEntry {
    entry.tier_evidence = Some(evidence(version));
    entry
}

fn found(cli: &str, model: &str, cli_id: &str) -> DiscoveredEntry {
    DiscoveredEntry {
        cli: cli.to_string(),
        model: model.to_string(),
        efforts: vec!["low".to_string()],
        cli_id: cli_id.to_string(),
        free: None,
        raw_observations: Vec::new(),
        probed_binary_hash: None,
        probed_sign_in: None,
        levels_source: None,
    }
}

fn empty_diff() -> CatalogDiff {
    CatalogDiff {
        added: Vec::new(),
        updated: Vec::new(),
        unchanged: Vec::new(),
        missing: Vec::new(),
        tier_updates: Vec::new(),
    }
}

fn tier_update(before: CatalogEntry, version: &str) -> CatalogUpdate {
    let after = with_evidence(row(&before.cli, &before.model, "a"), version);
    CatalogUpdate {
        before,
        after,
        changed: vec![CatalogChangedField::TierEvidence],
    }
}

fn version_of(entry: &CatalogEntry) -> Option<String> {
    entry.tier_evidence.as_ref().map(|e| e.version.clone())
}

#[test]
fn c5_tier_update_applies_apart_from_cli_and_effort_updates() {
    let before = row("codex", "model6 light", "a");
    let mut diff = empty_diff();
    let mut renamed = row("codex", "model6 light", "a2");
    renamed.efforts = vec!["high".to_string()];
    diff.updated.push(CatalogUpdate {
        before: row("codex", "model6 light", "a"),
        after: renamed,
        changed: vec![CatalogChangedField::CliId, CatalogChangedField::Efforts],
    });
    diff.tier_updates.push(tier_update(before, "v2"));
    let next = apply_diff(&[row("codex", "model6 light", "a")], &diff);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].cli_id.as_deref(), Some("a2"));
    assert_eq!(next[0].efforts, vec!["high".to_string()]);
    assert_eq!(version_of(&next[0]), Some("v2".to_string()));
}

#[test]
fn c5_tier_update_alone_keeps_cli_id_and_efforts() {
    let base = row("codex", "model6 light", "a");
    let mut diff = empty_diff();
    diff.tier_updates
        .push(tier_update(row("codex", "Model-6-Light", "a"), "v3"));
    let next = apply_diff(&[base], &diff);
    assert_eq!(next[0].cli_id.as_deref(), Some("a"));
    assert_eq!(next[0].efforts, vec!["low".to_string()]);
    assert_eq!(version_of(&next[0]), Some("v3".to_string()));
}

#[test]
fn c5_discovery_match_produces_no_tier_update_and_keeps_evidence() {
    let catalog = [with_evidence(row("codex", "model6 light", "a"), "v1")];
    let diff = diff_catalog(&catalog, &[found("codex", "model6 light", "a")]);
    assert!(diff.tier_updates.is_empty());
    assert_eq!(diff.unchanged.len(), 1);
    assert_eq!(version_of(&diff.unchanged[0]), Some("v1".to_string()));
}

#[test]
fn c5_cli_id_update_is_not_a_tier_update_and_keeps_evidence() {
    let catalog = [with_evidence(row("codex", "model6 light", "a"), "v1")];
    let diff = diff_catalog(&catalog, &[found("codex", "model6 light", "b")]);
    assert!(diff.tier_updates.is_empty());
    assert_eq!(diff.updated.len(), 1);
    assert!(matches!(
        diff.updated[0].changed.as_slice(),
        [CatalogChangedField::CliId]
    ));
    let next = apply_diff(&catalog, &diff);
    assert_eq!(next[0].cli_id.as_deref(), Some("b"));
    assert_eq!(version_of(&next[0]), Some("v1".to_string()));
}

#[test]
fn c5_empty_tier_updates_leave_evidence_alone() {
    let catalog = [with_evidence(row("codex", "model6 light", "a"), "v1")];
    let next = apply_diff(&catalog, &empty_diff());
    assert_eq!(next.len(), 1);
    assert_eq!(version_of(&next[0]), Some("v1".to_string()));
}

#[test]
fn c5_tier_update_for_unknown_row_is_ignored() {
    let catalog = [row("codex", "model6 light", "a")];
    let mut diff = empty_diff();
    diff.tier_updates
        .push(tier_update(row("codex", "model9", "a"), "v9"));
    let next = apply_diff(&catalog, &diff);
    assert_eq!(next.len(), 1);
    assert_eq!(version_of(&next[0]), None);
}

#[test]
fn c5_duplicate_tier_updates_last_one_wins() {
    let catalog = [row("codex", "model6 light", "a")];
    let mut diff = empty_diff();
    diff.tier_updates
        .push(tier_update(row("codex", "model6 light", "a"), "v1"));
    diff.tier_updates
        .push(tier_update(row("codex", "model6 light", "a"), "v2"));
    let next = apply_diff(&catalog, &diff);
    assert_eq!(next.len(), 1);
    assert_eq!(version_of(&next[0]), Some("v2".to_string()));
}

#[test]
fn c5_tier_update_does_not_reorder_or_remove_rows() {
    let catalog = [
        row("codex", "model-a", "a"),
        row("codex", "model-b", "b"),
        row("codex", "model-c", "c"),
    ];
    let mut diff = empty_diff();
    diff.tier_updates
        .push(tier_update(row("codex", "model-b", "b"), "v2"));
    let next = apply_diff(&catalog, &diff);
    let models: Vec<&str> = next.iter().map(|e| e.model.as_str()).collect();
    assert_eq!(models, ["model-a", "model-b", "model-c"]);
    assert_eq!(version_of(&next[0]), None);
    assert_eq!(version_of(&next[1]), Some("v2".to_string()));
    assert_eq!(version_of(&next[2]), None);
}

#[test]
fn c5_missing_row_keeps_evidence_and_is_never_removed() {
    let catalog = [
        with_evidence(row("codex", "model-a", "a"), "v1"),
        row("codex", "model-b", "b"),
    ];
    let diff = diff_catalog(&catalog, &[found("codex", "model-b", "b")]);
    assert_eq!(diff.missing.len(), 1);
    assert_eq!(diff.missing[0].model, "model-a");
    assert_eq!(version_of(&diff.missing[0]), Some("v1".to_string()));
    assert!(diff.tier_updates.is_empty());
    let next = apply_diff(&catalog, &diff);
    assert_eq!(next.len(), 2);
    assert_eq!(version_of(&next[0]), Some("v1".to_string()));
}

#[test]
fn c5_missing_none_when_every_row_is_discovered() {
    let catalog = [row("codex", "model-a", "a")];
    let diff = diff_catalog(&catalog, &[found("codex", "Model A", "a")]);
    assert!(diff.missing.is_empty());
    assert_eq!(diff.unchanged.len(), 1);
}

#[test]
fn c5_missing_ignores_cli_with_nothing_discovered() {
    let catalog = [row("codex", "model-a", "a"), row("other", "model-z", "z")];
    let diff = diff_catalog(&catalog, &[found("codex", "model-a", "a")]);
    assert!(diff.missing.is_empty());
}
