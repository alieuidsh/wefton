use std::collections::BTreeMap;
use std::time::UNIX_EPOCH;
use wefton_feature_ports::model_choice::{
    CatalogState, EffectiveTierSource, TaskTierMap, TaskTierMapEntries, TaskTierMapProvenance,
    TaskType, Tier, TierConfidence, TierEvidence, TierEvidenceSource, TierOverride, TierProjection,
    TierRow,
};
use wefton_model_rules::model_policy::{CatalogEntry, ModelAssignments, ModelPolicy};
use wefton_model_rules::tier_registry::{RegistryConfidence, RegistryEntry, TierRegistry};
use wefton_model_rules::tiers::{
    DiscoveryTierLabel, default_task_tier_map, project_tiers, recommended_tier,
};

fn policy() -> ModelPolicy {
    ModelPolicy {
        catalog: vec![CatalogEntry {
            cli: "rt-a".into(),
            model: "model-a".into(),
            efforts: Vec::new(),
            cli_id: None,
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
        }],
        assignments: ModelAssignments {
            leader: None,
            runtimes: BTreeMap::new(),
        },
        leader_agent_id: None,
        agent_overrides: BTreeMap::new(),
        task_tier_map: None,
        revision: 8,
        allowed_models: Vec::new(),
        denied_models: Vec::new(),
    }
}
fn registry() -> TierRegistry {
    TierRegistry {
        version: 1,
        revision: "r1".into(),
        revised_at: UNIX_EPOCH,
        entries: vec![RegistryEntry {
            runtime_key: "rt-a".into(),
            canonical_model_id: "model-a".into(),
            tier: Some(Tier::Working),
            source_ref: Some("e1".into()),
            basis: "source".into(),
            observed_at: Some(UNIX_EPOCH),
            revised_at: UNIX_EPOCH,
            rule: "exact".into(),
            version: "r1".into(),
            confidence: RegistryConfidence::Curated,
            reason: None,
        }],
    }
}
fn evidence() -> TierEvidence {
    TierEvidence {
        tier: Tier::Working,
        source: TierEvidenceSource::Registry,
        source_ref: "e1".into(),
        observed_at: UNIX_EPOCH,
        revised_at: UNIX_EPOCH,
        rule: "exact".into(),
        version: "r1".into(),
        confidence: TierConfidence::Curated,
    }
}
fn override_value() -> TierOverride {
    TierOverride {
        tier: Tier::Top,
        actor: "human:H".into(),
        changed_at: UNIX_EPOCH,
        reason: "review capability".into(),
        policy_revision: 8,
        event_id: "a8".into(),
    }
}
fn projection() -> TierProjection {
    TierProjection {
        version: 1,
        policy_revision: 8,
        registry_revision: "r1".into(),
        rows: vec![TierRow {
            runtime_key: "rt-a".into(),
            canonical_model_id: "model-a".into(),
            cli_id: "model-a".into(),
            effective_tier: Some(Tier::Working),
            untiered_reason: None,
            effective_source: EffectiveTierSource::Registry,
            evidence: Some(evidence()),
            classification_override: None,
            conflicts: Vec::new(),
            catalog_state: CatalogState::Listed,
        }],
    }
}
#[test]
fn tier_default_map() {
    let expected = TaskTierMap {
        version: 1,
        entries: TaskTierMapEntries {
            design_draft: Tier::Top,
            review: Tier::Top,
            implementation: Tier::Working,
            test_run: Tier::Working,
            code_fix: Tier::Working,
            build: Tier::Working,
            mechanical_edit: Tier::Working,
        },
        provenance: None,
    };
    assert!(default_task_tier_map() == expected, "default mapping");
}
#[test]
fn tier_recommendations() {
    let mut map = default_task_tier_map();
    for (task, expected) in [
        (TaskType::DesignDraft, Tier::Top),
        (TaskType::Review, Tier::Top),
        (TaskType::Implementation, Tier::Working),
        (TaskType::TestRun, Tier::Working),
        (TaskType::CodeFix, Tier::Working),
        (TaskType::Build, Tier::Working),
        (TaskType::MechanicalEdit, Tier::Working),
    ] {
        assert!(
            recommended_tier(&map, task) == expected,
            "default recommendation"
        );
    }
    map.entries.review = Tier::Working;
    assert!(
        recommended_tier(&map, TaskType::Review) == Tier::Working,
        "edited recommendation"
    );
}
#[test]
fn tier_registry_projection() {
    assert!(
        project_tiers(&policy(), &registry(), &[]) == projection(),
        "registry evidence"
    );
}
#[test]
fn tier_override_projection() {
    let mut policy = policy();
    policy.catalog[0].tier_override = Some(override_value());
    let mut expected = projection();
    expected.rows[0].effective_tier = Some(Tier::Top);
    expected.rows[0].effective_source = EffectiveTierSource::Human;
    expected.rows[0].classification_override = Some(override_value());
    expected.rows[0].conflicts = vec!["registry:working".into()];
    assert!(
        project_tiers(&policy, &registry(), &[]) == expected,
        "human override"
    );
}
#[test]
fn tier_discovery_conflict() {
    let label = DiscoveryTierLabel {
        runtime_key: "rt-a".into(),
        canonical_model_id: "model-a".into(),
        tier: Some(Tier::Light),
    };
    let mut expected = projection();
    expected.rows[0].conflicts = vec!["discovery:light".into()];
    assert!(
        project_tiers(&policy(), &registry(), &[label]) == expected,
        "registry precedence"
    );
}
#[test]
fn tier_unknown_projection() {
    let mut registry = registry();
    registry.entries.clear();
    let mut expected = projection();
    expected.rows[0].effective_tier = None;
    expected.rows[0].effective_source = EffectiveTierSource::Unknown;
    expected.rows[0].untiered_reason = Some("no_tier_evidence".into());
    expected.rows[0].evidence = None;
    assert!(
        project_tiers(&policy(), &registry, &[]) == expected,
        "unknown evidence"
    );
}
#[test]
fn tier_discovery_from_unknown_registry() {
    let mut registry = registry();
    registry.entries[0].tier = None;
    registry.entries[0].source_ref = None;
    registry.entries[0].observed_at = None;
    registry.entries[0].confidence = RegistryConfidence::Unknown;
    registry.entries[0].reason = Some("classification_evidence_missing".into());
    let label = DiscoveryTierLabel {
        runtime_key: "rt-a".into(),
        canonical_model_id: "model-a".into(),
        tier: Some(Tier::Light),
    };
    let mut expected = projection();
    expected.rows[0].effective_tier = Some(Tier::Light);
    expected.rows[0].effective_source = EffectiveTierSource::Discovery;
    expected.rows[0].evidence = None;
    assert!(
        project_tiers(&policy(), &registry, &[label]) == expected,
        "discovery fallback"
    );
}
#[test]
fn tier_both_conflicts() {
    let mut policy = policy();
    policy.catalog[0].tier_override = Some(override_value());
    let label = DiscoveryTierLabel {
        runtime_key: "rt-a".into(),
        canonical_model_id: "model-a".into(),
        tier: Some(Tier::Light),
    };
    let mut expected = projection();
    expected.rows[0].effective_tier = Some(Tier::Top);
    expected.rows[0].effective_source = EffectiveTierSource::Human;
    expected.rows[0].classification_override = Some(override_value());
    expected.rows[0].conflicts = vec!["registry:working".into(), "discovery:light".into()];
    assert!(
        project_tiers(&policy, &registry(), &[label]) == expected,
        "ordered conflicts"
    );
}
#[test]
fn tier_empty_catalog() {
    let mut policy = policy();
    policy.catalog.clear();
    let mut expected = projection();
    expected.rows.clear();
    assert!(
        project_tiers(&policy, &registry(), &[]) == expected,
        "no catalog rows"
    );
}
#[test]
fn tier_catalog_order_and_availability() {
    let mut policy = policy();
    let base = policy.catalog[0].clone();
    policy.catalog[0].cli = "rt-b".into();
    policy.catalog[0].model = "m1".into();
    policy.catalog[0].available = Some(false);
    let mut second = base.clone();
    second.model = "m2".into();
    second.available = Some(true);
    let mut third = base;
    third.model = "m1".into();
    policy.catalog.extend([second, third]);
    let result = project_tiers(&policy, &registry(), &[]);
    let rows = result
        .rows
        .iter()
        .map(|row| {
            (
                row.runtime_key.as_str(),
                row.canonical_model_id.as_str(),
                row.catalog_state.clone(),
            )
        })
        .collect::<Vec<_>>();
    assert!(
        rows == vec![
            ("rt-a", "m1", CatalogState::Listed),
            ("rt-a", "m2", CatalogState::Listed),
            ("rt-b", "m1", CatalogState::SuspectedRemoved),
        ],
        "ordered identities and states"
    );
}

#[test]
fn tier_equal_override_has_no_conflict() {
    let mut policy = policy();
    let mut human = override_value();
    human.tier = Tier::Working;
    policy.catalog[0].tier_override = Some(human.clone());
    let mut expected = projection();
    expected.rows[0].effective_source = EffectiveTierSource::Human;
    expected.rows[0].classification_override = Some(human);
    assert!(
        project_tiers(&policy, &registry(), &[]) == expected,
        "equal registry tier is not a conflict"
    );
}

#[test]
fn tier_discovery_none_is_untiered() {
    let mut registry = registry();
    registry.entries.clear();
    let label = DiscoveryTierLabel {
        runtime_key: "rt-a".into(),
        canonical_model_id: "model-a".into(),
        tier: None,
    };
    let mut expected = projection();
    expected.rows[0].effective_tier = None;
    expected.rows[0].effective_source = EffectiveTierSource::Unknown;
    expected.rows[0].untiered_reason = Some("no_tier_evidence".into());
    expected.rows[0].evidence = None;
    assert!(
        project_tiers(&policy(), &registry, &[label]) == expected,
        "missing label does not classify"
    );
}

#[test]
fn tier_discovery_uses_first_label() {
    let mut registry = registry();
    registry.entries.clear();
    let first = DiscoveryTierLabel {
        runtime_key: "rt-a".into(),
        canonical_model_id: "model-a".into(),
        tier: Some(Tier::Light),
    };
    let mut second = first.clone();
    second.tier = Some(Tier::Top);
    let mut expected = projection();
    expected.rows[0].effective_tier = Some(Tier::Light);
    expected.rows[0].effective_source = EffectiveTierSource::Discovery;
    expected.rows[0].evidence = None;
    assert!(
        project_tiers(&policy(), &registry, &[first, second]) == expected,
        "first label wins"
    );
}

#[test]
fn tier_discovery_evidence_preserved() {
    let mut registry = registry();
    registry.entries.clear();
    let mut policy = policy();
    let mut evidence = evidence();
    evidence.tier = Tier::Light;
    evidence.source = TierEvidenceSource::Discovery;
    policy.catalog[0].tier_evidence = Some(evidence.clone());
    let label = DiscoveryTierLabel {
        runtime_key: "rt-a".into(),
        canonical_model_id: "model-a".into(),
        tier: Some(Tier::Light),
    };
    let mut expected = projection();
    expected.rows[0].effective_tier = Some(Tier::Light);
    expected.rows[0].effective_source = EffectiveTierSource::Discovery;
    expected.rows[0].evidence = Some(evidence);
    assert!(
        project_tiers(&policy, &registry, &[label]) == expected,
        "matching discovery evidence is retained"
    );
}

#[test]
fn tier_registry_absent_catalog_ignored() {
    let mut registry = registry();
    let mut absent = registry.entries[0].clone();
    absent.canonical_model_id = "model-absent".into();
    registry.entries.push(absent);
    assert!(
        project_tiers(&policy(), &registry, &[]) == projection(),
        "registry does not add rows"
    );
}

#[test]
fn tier_three_registry_tiers_and_unknown() {
    let mut policy = policy();
    let mut registry = registry();
    registry.entries[0].tier = Some(Tier::Top);
    for (name, tier) in [
        ("model-b", Some(Tier::Working)),
        ("model-c", Some(Tier::Light)),
        ("model-u", None),
    ] {
        let mut entry = policy.catalog[0].clone();
        entry.model = name.into();
        policy.catalog.push(entry);
        if let Some(tier) = tier {
            let mut row = registry.entries[0].clone();
            row.canonical_model_id = name.into();
            row.tier = Some(tier);
            registry.entries.push(row);
        }
    }
    let mut expected = projection();
    expected.rows[0].effective_tier = Some(Tier::Top);
    expected.rows[0].evidence.as_mut().unwrap().tier = Tier::Top;
    for (name, tier) in [
        ("model-b", Some(Tier::Working)),
        ("model-c", Some(Tier::Light)),
        ("model-u", None),
    ] {
        let mut row = expected.rows[0].clone();
        row.canonical_model_id = name.into();
        row.cli_id = name.into();
        row.effective_tier = tier.clone();
        if let Some(tier) = tier {
            row.evidence.as_mut().unwrap().tier = tier;
        } else {
            row.evidence = None;
            row.effective_source = EffectiveTierSource::Unknown;
            row.untiered_reason = Some("no_tier_evidence".into());
        }
        expected.rows.push(row);
    }
    assert!(
        project_tiers(&policy, &registry, &[]) == expected,
        "registry tiers and unknown projection"
    );
}

#[test]
fn tier_policy_empty_id() {
    let mut policy = policy();
    policy.catalog[0].cli.clear();
    let mut expected = projection();
    expected.rows[0].runtime_key.clear();
    expected.rows[0].effective_tier = None;
    expected.rows[0].effective_source = EffectiveTierSource::Unknown;
    expected.rows[0].untiered_reason = Some("no_tier_evidence".into());
    expected.rows[0].evidence = None;
    assert!(
        project_tiers(&policy, &registry(), &[]) == expected,
        "tier_policy_empty_id"
    );
}

#[test]
fn tier_policy_odd_id_cases() {
    for (name, id, message) in [
        (
            "tier_policy_whitespace_id",
            " ",
            "tier_policy_whitespace_id",
        ),
        ("tier_policy_unicode_id", "é", "tier_policy_unicode_id"),
        (
            "tier_policy_unknown_identity",
            "unknown",
            "unknown policy identity",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut policy = policy();
        policy.catalog[0].cli = id.into();
        let mut expected = projection();
        expected.rows[0].runtime_key = id.into();
        expected.rows[0].effective_tier = None;
        expected.rows[0].effective_source = EffectiveTierSource::Unknown;
        expected.rows[0].untiered_reason = Some("no_tier_evidence".into());
        expected.rows[0].evidence = None;
        assert!(
            project_tiers(&policy, &registry(), &[]) == expected,
            "{message} (case {name})"
        );
    }
}

#[test]
fn tier_policy_zero_revision() {
    let mut policy = policy();
    policy.revision = 0;
    let mut expected = projection();
    expected.policy_revision = 0;
    assert!(
        project_tiers(&policy, &registry(), &[]) == expected,
        "tier_policy_zero_revision"
    );
}

#[test]
fn tier_policy_duplicate_rows() {
    let mut policy = policy();
    policy.catalog.push(policy.catalog[0].clone());
    let mut expected = projection();
    expected.rows.push(expected.rows[0].clone());
    assert!(
        project_tiers(&policy, &registry(), &[]) == expected,
        "tier_policy_duplicate_rows"
    );
}

#[test]
fn tier_registry_zero_version() {
    let mut registry = registry();
    registry.version = 0;
    let expected = projection();
    assert!(
        project_tiers(&policy(), &registry, &[]) == expected,
        "tier_registry_zero_version"
    );
}

#[test]
fn tier_registry_unicode_revision() {
    let mut registry = registry();
    registry.revision = "é".into();
    let mut expected = projection();
    expected.registry_revision = "é".into();
    assert!(
        project_tiers(&policy(), &registry, &[]) == expected,
        "tier_registry_unicode_revision"
    );
}

#[test]
fn tier_registry_empty_revision() {
    let mut registry = registry();
    registry.revision.clear();
    let mut expected = projection();
    expected.registry_revision.clear();
    assert!(
        project_tiers(&policy(), &registry, &[]) == expected,
        "tier_registry_empty_revision"
    );
}

#[test]
fn tier_registry_whitespace_revision() {
    let mut registry = registry();
    registry.revision = " ".into();
    let mut expected = projection();
    expected.registry_revision = " ".into();
    assert!(
        project_tiers(&policy(), &registry, &[]) == expected,
        "tier_registry_whitespace_revision"
    );
}

#[test]
fn tier_registry_duplicate_rows() {
    let mut registry = registry();
    registry.entries.push(registry.entries[0].clone());
    let expected = projection();
    assert!(
        project_tiers(&policy(), &registry, &[]) == expected,
        "tier_registry_duplicate_rows"
    );
}

#[test]
fn tier_discovery_identity_cases() {
    for (name, runtime_key) in [
        ("tier_discovery_empty_identity", ""),
        ("tier_discovery_whitespace_identity", " "),
        ("tier_discovery_unknown_identity", "unknown"),
        ("tier_discovery_unicode_identity", "é"),
    ] {
        let _case_name = crate::CaseName(name);
        let label = DiscoveryTierLabel {
            runtime_key: runtime_key.into(),
            canonical_model_id: "model-a".into(),
            tier: Some(Tier::Light),
        };
        assert!(
            project_tiers(&policy(), &registry(), &[label]) == projection(),
            "nonmatching discovery identity (case {name})"
        );
    }
}

#[test]
fn tier_registry_unknown_identity() {
    let mut registry = registry();
    registry.entries[0].runtime_key = "unknown".into();
    let mut expected = projection();
    expected.rows[0].effective_tier = None;
    expected.rows[0].effective_source = EffectiveTierSource::Unknown;
    expected.rows[0].untiered_reason = Some("no_tier_evidence".into());
    expected.rows[0].evidence = None;
    assert!(
        project_tiers(&policy(), &registry, &[]) == expected,
        "unknown registry identity"
    );
}

#[test]
fn tier_discovery_empty_slice() {
    assert!(
        project_tiers(&policy(), &registry(), &[]) == projection(),
        "empty discovery slice"
    );
}

#[test]
fn tier_policy_without_override() {
    assert!(
        project_tiers(&policy(), &registry(), &[]) == projection(),
        "absent optional override"
    );
}

#[test]
fn tier_registry_missing_source() {
    let mut registry = registry();
    registry.entries[0].source_ref = None;
    let mut expected = projection();
    expected.rows[0].evidence = None;
    assert!(
        project_tiers(&policy(), &registry, &[]) == expected,
        "incomplete registry evidence is not emitted"
    );
}

#[test]
fn tier_map_override_review() {
    let mut map = default_task_tier_map();
    map.entries.review = Tier::Working;
    assert!(
        recommended_tier(&map, TaskType::Review) == Tier::Working,
        "map review override"
    );
}

#[test]
fn tier_map_zero_version() {
    let mut map = default_task_tier_map();
    map.version = 0;
    assert!(
        recommended_tier(&map, TaskType::Review) == Tier::Top,
        "map version does not change lookup"
    );
}

#[test]
fn tier_map_default_review() {
    assert!(
        recommended_tier(&default_task_tier_map(), TaskType::Review) == Tier::Top,
        "default review tier"
    );
}

#[test]
fn tier_unknown_registry_without_discovery() {
    let mut registry = registry();
    registry.entries[0].tier = None;
    registry.entries[0].source_ref = None;
    registry.entries[0].observed_at = None;
    registry.entries[0].confidence = RegistryConfidence::Unknown;
    registry.entries[0].reason = Some("classification_evidence_missing".into());
    let mut expected = projection();
    expected.rows[0].effective_tier = None;
    expected.rows[0].effective_source = EffectiveTierSource::Unknown;
    expected.rows[0].untiered_reason = Some("no_tier_evidence".into());
    expected.rows[0].evidence = None;
    assert!(
        project_tiers(&policy(), &registry, &[]) == expected,
        "unknown registry without discovery"
    );
}

#[test]
fn tier_map_edit_keeps_other_recommendations() {
    let mut map = default_task_tier_map();
    map.entries.review = Tier::Working;
    for (task, tier) in [
        (TaskType::DesignDraft, Tier::Top),
        (TaskType::Review, Tier::Working),
        (TaskType::Implementation, Tier::Working),
        (TaskType::TestRun, Tier::Working),
        (TaskType::CodeFix, Tier::Working),
        (TaskType::Build, Tier::Working),
        (TaskType::MechanicalEdit, Tier::Working),
    ] {
        assert!(
            recommended_tier(&map, task) == tier,
            "edited map recommendation"
        );
    }
}

#[test]
fn tier_map_actor_cases() {
    for (name, actor, message) in [
        ("tier_map_empty_actor", "", "empty actor"),
        ("tier_map_whitespace_actor", " ", "whitespace actor"),
        ("tier_map_unknown_actor", "unknown", "unknown actor"),
        ("tier_map_unicode_actor", "é", "unicode actor"),
    ] {
        let _case_name = crate::CaseName(name);
        let mut map = default_task_tier_map();
        map.provenance = Some(TaskTierMapProvenance {
            actor: actor.into(),
            changed_at: UNIX_EPOCH,
            policy_revision: 1,
            event_id: "e".into(),
        });
        assert!(
            recommended_tier(&map, TaskType::Review) == Tier::Top,
            "{message} (case {name})"
        );
    }
}
