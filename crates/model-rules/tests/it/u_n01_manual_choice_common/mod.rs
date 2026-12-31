pub(crate) fn manual_fixture() -> Option<(
    wefton_feature_ports::model_choice::ProposedChoice,
    wefton_feature_ports::model_choice::TierProjection,
    wefton_feature_ports::model_choice::ChoiceRequest,
)> {
    use std::collections::BTreeMap;
    use wefton_feature_ports::model_choice::*;
    let effective = EffectiveChoice {
        task_type: None,
        tier: None,
        runtime_key: "runtime-a".into(),
        model: Some("model-a".into()),
        cli_id: None,
        catalog_identity_reason: Some("not_in_catalog_legacy".into()),
        effort: None,
    };
    let requested = RequestedChoice {
        task_type: None,
        tier: None,
        runtime_key: Some("runtime-a".into()),
        model: Some("model-a".into()),
        effort: None,
        require_tier: false,
        task_class: None,
    };
    let snapshot = RoutingSnapshotV1 {
        version: 1,
        routing_auto: false,
        automatic: None,
        origin: ChoiceOrigin::Explicit,
        retained: effective.clone(),
        human_dimensions: vec![],
        task_map: TaskTierMap {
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
        },
        task_class: None,
        role: None,
        audit_of: None,
        authors: vec![],
        effective_author: None,
        review_kind: RoutingReviewKind::Unit,
        verified_companion: None,
        class_map: BTreeMap::from([
            ("A".into(), (Tier::High, Tier::Top)),
            ("B".into(), (Tier::Mid, Tier::High)),
            ("C".into(), (Tier::Low, Tier::Mid)),
            ("D".into(), (Tier::Low, Tier::Mid)),
        ]),
        settings_revision: 0,
        decision_revision: None,
        retained_request_ref: None,
        allowed_models: vec![],
        denied_models: vec![],
        restrictions_valid: true,
        allow_api_key_models: false,
        pins: vec![],
        tuning_pin_event_id: None,
        candidates: vec![],
        gate_expectations: vec![],
    };
    let routing_context = validate_routing_snapshot(snapshot).ok()?;
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_794_614_400);
    let request = ChoiceRequest {
        project_id: "project-a".into(),
        actor: "agent:agent-a".into(),
        task_id: None,
        agent_id: "agent-a".into(),
        requested: requested.clone(),
        tier_reason: None,
        classification_reason: None,
        evaluation_id: "evaluation-a".into(),
        proposed_at: at,
        routing_context,
    };
    let choice = ProposedChoice {
        version: 1,
        choice_id: "pc_8b3905df9521537fb6aa5b3ee330ad5837ca7d99fe150f7972c729ead565867e".into(),
        stage: ProposedStage::Proposed,
        project_id: "project-a".into(),
        task_id: None,
        run_id: None,
        requested,
        effective,
        recommended_tier: None,
        classification_reason: None,
        tier_reason: None,
        selection_source: SelectionSource::Legacy,
        override_ref: None,
        actor: "agent:agent-a".into(),
        policy_revision: 0,
        map_version: 1,
        registry_revision: "absent".into(),
        evidence_refs: vec!["no_tier_evidence".into()],
        gate_outcomes: vec![],
        proposed_at: at,
    };
    let tiers = TierProjection {
        version: 1,
        policy_revision: 0,
        registry_revision: "absent".into(),
        rows: vec![],
    };
    Some((choice, tiers, request))
}
