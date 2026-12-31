#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryTierLabel {
    pub runtime_key: String,
    pub canonical_model_id: String,
    pub tier: Option<wefton_feature_ports::model_choice::Tier>,
}

pub fn project_tiers(
    _policy: &crate::model_policy::ModelPolicy,
    _registry: &crate::tier_registry::TierRegistry,
    _discovery: &[crate::tiers::DiscoveryTierLabel],
) -> wefton_feature_ports::model_choice::TierProjection {
    use wefton_feature_ports::model_choice::{
        CatalogState, EffectiveTierSource, TierConfidence, TierEvidence, TierEvidenceSource,
        TierProjection, TierRow,
    };
    let mut rows = Vec::new();
    for entry in &_policy.catalog {
        let registry = _registry.entries.iter().find(|row| {
            row.runtime_key == entry.cli
                && row.canonical_model_id == entry.model
                && row.confidence == crate::tier_registry::RegistryConfidence::Curated
                && row.tier.is_some()
        });
        let label = _discovery
            .iter()
            .find(|row| row.runtime_key == entry.cli && row.canonical_model_id == entry.model)
            .and_then(|row| row.tier.clone());
        let registry_tier = registry.and_then(|row| row.tier.clone());
        let human = entry.tier_override.as_ref().map(|value| value.tier.clone());
        let (effective_tier, effective_source) = if let Some(tier) = human.clone() {
            (Some(tier), EffectiveTierSource::Human)
        } else if let Some(tier) = registry_tier.clone() {
            (Some(tier), EffectiveTierSource::Registry)
        } else if let Some(tier) = label.clone() {
            (Some(tier), EffectiveTierSource::Discovery)
        } else {
            (None, EffectiveTierSource::Unknown)
        };
        let evidence = if let Some(row) = registry {
            match (&row.tier, &row.source_ref, row.observed_at) {
                (Some(tier), Some(source_ref), Some(observed_at)) => Some(TierEvidence {
                    tier: tier.clone(),
                    source: TierEvidenceSource::Registry,
                    source_ref: source_ref.clone(),
                    observed_at,
                    revised_at: row.revised_at,
                    rule: row.rule.clone(),
                    version: row.version.clone(),
                    confidence: TierConfidence::Curated,
                }),
                _ => None,
            }
        } else {
            entry
                .tier_evidence
                .as_ref()
                .filter(|evidence| {
                    evidence.source == TierEvidenceSource::Discovery
                        && label.as_ref() == Some(&evidence.tier)
                })
                .cloned()
        };
        let mut conflicts = Vec::new();
        if human.is_some()
            && human != registry_tier
            && let Some(tier) = registry_tier.as_ref()
        {
            conflicts.push(format!("registry:{}", tier_name(tier)));
        }
        if (human.is_some() || registry_tier.is_some())
            && label != effective_tier
            && let Some(tier) = label.as_ref()
        {
            conflicts.push(format!("discovery:{}", tier_name(tier)));
        }
        rows.push(TierRow {
            runtime_key: entry.cli.clone(),
            canonical_model_id: entry.model.clone(),
            cli_id: entry.cli_id.clone().unwrap_or_else(|| entry.model.clone()),
            untiered_reason: effective_tier.is_none().then(|| "no_tier_evidence".into()),
            effective_tier,
            effective_source,
            evidence,
            classification_override: entry.tier_override.clone(),
            conflicts,
            catalog_state: if entry.available == Some(false) {
                CatalogState::SuspectedRemoved
            } else {
                CatalogState::Listed
            },
        });
    }
    rows.sort_by(|a, b| {
        a.runtime_key
            .cmp(&b.runtime_key)
            .then_with(|| a.canonical_model_id.cmp(&b.canonical_model_id))
    });
    TierProjection {
        version: 1,
        policy_revision: _policy.revision,
        registry_revision: _registry.revision.clone(),
        rows,
    }
}

fn tier_name(tier: &wefton_feature_ports::model_choice::Tier) -> &'static str {
    use wefton_feature_ports::model_choice::Tier;
    match tier {
        Tier::Top => "top",
        Tier::Working => "working",
        Tier::Light => "light",
        Tier::High => "high",
        Tier::Mid => "mid",
        Tier::Low => "low",
    }
}

pub fn default_task_tier_map() -> wefton_feature_ports::model_choice::TaskTierMap {
    use wefton_feature_ports::model_choice::{TaskTierMap, TaskTierMapEntries, Tier};
    TaskTierMap {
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
    }
}

pub fn recommended_tier(
    _map: &wefton_feature_ports::model_choice::TaskTierMap,
    _task_type: wefton_feature_ports::model_choice::TaskType,
) -> wefton_feature_ports::model_choice::Tier {
    use wefton_feature_ports::model_choice::TaskType;
    match _task_type {
        TaskType::DesignDraft => _map.entries.design_draft.clone(),
        TaskType::Review => _map.entries.review.clone(),
        TaskType::Implementation => _map.entries.implementation.clone(),
        TaskType::TestRun => _map.entries.test_run.clone(),
        TaskType::CodeFix => _map.entries.code_fix.clone(),
        TaskType::Build => _map.entries.build.clone(),
        TaskType::MechanicalEdit => _map.entries.mechanical_edit.clone(),
    }
}
