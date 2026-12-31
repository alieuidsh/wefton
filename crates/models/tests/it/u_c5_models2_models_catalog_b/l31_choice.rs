use super::*;

fn l31_manual_fixture() -> Option<(
    wefton_feature_ports::model_choice::ProposedChoice,
    wefton_feature_ports::model_choice::TierProjection,
    wefton_feature_ports::model_choice::ChoiceRequest,
)> {
    use std::collections::BTreeMap;
    use wefton_feature_ports::model_choice::*;
    let effective = EffectiveChoice {
        task_type: None,
        tier: None,
        runtime_key: "rt-a".into(),
        model: Some("model-x".into()),
        cli_id: None,
        catalog_identity_reason: Some("not_in_catalog_legacy".into()),
        effort: None,
    };
    let requested = RequestedChoice {
        task_type: None,
        tier: None,
        runtime_key: Some("rt-a".into()),
        model: Some("model-x".into()),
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
        project_id: "p1".into(),
        actor: "agent:lead".into(),
        task_id: None,
        agent_id: "a1".into(),
        requested: requested.clone(),
        tier_reason: None,
        classification_reason: None,
        evaluation_id: "eval-1".into(),
        proposed_at: at,
        routing_context,
    };
    let choice = ProposedChoice {
        version: 1,
        choice_id: "pc_daeef9a1f10913525df3fc466b1000826f4a20de144722fe47895a23b9a69b21".into(),
        stage: ProposedStage::Proposed,
        project_id: "p1".into(),
        task_id: None,
        run_id: None,
        requested,
        effective,
        recommended_tier: None,
        classification_reason: None,
        tier_reason: None,
        selection_source: SelectionSource::Legacy,
        override_ref: None,
        actor: "agent:lead".into(),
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

#[test]
fn l31_explicit_spawn_and_refusals() {
    use wefton_feature_ports::model_choice::{
        ChoiceOrigin, ChoiceOutcome, ChoiceSource, routing_snapshot, validate_routing_snapshot,
    };
    let world = Arc::new(ports());
    seed_policy(
        &world.world,
        vec![object(vec![
            ("cli", text("rt-a")),
            ("model", text("model-x")),
            ("efforts", JsonValue::Array(vec![text("high")])),
        ])],
        JsonValue::Object(BTreeMap::new()),
        None,
    );
    let service = wefton_models::explain::model_choice_service(world);
    let (_, tiers, mut req) = l31_manual_fixture().unwrap();
    req.requested.effort = Some("high".into());
    let mut snapshot = routing_snapshot(&req.routing_context).clone();
    snapshot.retained.effort = Some("high".into());
    snapshot.retained.catalog_identity_reason = None;
    req.routing_context = validate_routing_snapshot(snapshot.clone()).unwrap();
    let selected = service.select(&req, &tiers, &[], &[], None).unwrap();
    match selected.outcome {
        ChoiceOutcome::Selected(choice) => {
            assert_eq!(choice.effective.model.as_deref(), Some("model-x"));
            assert_eq!(choice.effective.effort.as_deref(), Some("high"));
        }
        _ => panic!("expected selection"),
    }
    let assert_refusal = |request: &wefton_feature_ports::model_choice::ChoiceRequest,
                          expected: &str| {
        let err = service.select(request, &tiers, &[], &[], None).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(reason(&err), expected);
    };
    let mut missing = req.clone();
    missing.requested.effort = None;
    assert_refusal(&missing, "explicit_spawn_choice_required");
    let mut absent = req.clone();
    absent.requested.model = Some("absent".into());
    let mut snap = snapshot.clone();
    snap.retained.model = Some("absent".into());
    absent.routing_context = validate_routing_snapshot(snap).unwrap();
    assert_refusal(&absent, "model_not_in_catalog");
    let mut effort = req.clone();
    effort.requested.effort = Some("low".into());
    let mut snap = snapshot.clone();
    snap.retained.effort = Some("low".into());
    effort.routing_context = validate_routing_snapshot(snap).unwrap();
    assert_refusal(&effort, "effort_not_in_model");
    let mut restricted = req.clone();
    let mut snap = snapshot.clone();
    snap.denied_models.push("model-x".into());
    restricted.routing_context = validate_routing_snapshot(snap).unwrap();
    assert_refusal(&restricted, "choice_path_unsupported");
    let mut automatic = req.clone();
    let mut snap = snapshot.clone();
    snap.routing_auto = true;
    automatic.routing_context = validate_routing_snapshot(snap).unwrap();
    assert_refusal(&automatic, "choice_path_unsupported");
    let override_ = wefton_feature_ports::model_choice::TaskModelOverride {
        id: "o".into(),
        revision: 1,
        policy_revision: 1,
        project_id: "p1".into(),
        task_id: "t".into(),
        mode: wefton_feature_ports::model_choice::OverrideMode::Model,
        tier: None,
        runtime_key: Some("rt-a".into()),
        model: Some("model-x".into()),
        effort: Some("high".into()),
        actor: "human".into(),
        changed_at: UNIX_EPOCH,
        event_id: "event".into(),
    };
    let err = service
        .select(&req, &tiers, &[], &[], Some(&override_))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(reason(&err), "choice_path_unsupported");
    let mut retained = req.clone();
    let mut snap = snapshot;
    snap.origin = ChoiceOrigin::Review;
    retained.routing_context = validate_routing_snapshot(snap).unwrap();
    assert_refusal(&retained, "choice_path_unsupported");
    // Retained choices derive from stored agent rows; with no agents or
    // tasks seeded, both selectors yield empty views instead of refusing.
    for selector in [
        wefton_feature_ports::model_choice::ChoiceSelector::Task("t".into()),
        wefton_feature_ports::model_choice::ChoiceSelector::Run("r".into()),
    ] {
        let choices = service
            .admitted_choices("p1", &selector, "agent:lead")
            .expect("retained lookup");
        assert!(choices.is_empty());
    }
}

#[test]
fn reviewed_catalog_follows_current_policy_with_cached_discovery() {
    use wefton_feature_ports::models::{ModelService, SpawnCatalogEntry};
    let state = Arc::new(ports());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = calls.clone();
    let service = model_catalog_service(
        state.clone(),
        Arc::new(Plugins { entries: 0 }),
        Arc::new(Isolation { sandbox: true }),
        Arc::new(Backend {
            world: Arc::new(World::default()),
        }),
    )
    .with_reviewed_discovery(Box::new(move |id| {
        if id != "xai.grok" {
            return vec![];
        }
        observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ["m-a", "m-b"]
            .map(|model| SpawnCatalogEntry {
                runtime: id.into(),
                model: model.into(),
                cli_id: Some(model.into()),
                efforts: vec![],
                tier: None,
            })
            .to_vec()
    }));
    assert!(service.stored_spawn_catalog().unwrap().is_empty());
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 0);
    let ids = || {
        service
            .spawn_model_policy()
            .unwrap()
            .catalog
            .into_iter()
            .map(|row| row.model)
            .collect::<Vec<_>>()
    };
    if !cfg!(target_os = "linux") {
        // The reviewed ACP route is Linux-only: off Linux the catalog never
        // offers discovered models for a runtime it cannot launch, and the
        // discovery is never run. The current policy alone decides.
        assert!(ids().is_empty());
        seed_policy(
            &state.world,
            policy_catalog(&[("grok", "m-b")]),
            JsonValue::Null,
            None,
        );
        assert_eq!(ids(), ["m-b"]);
        state
            .world
            .records
            .lock()
            .unwrap()
            .remove(&("model-policy".into(), "policy".into()));
        assert!(ids().is_empty());
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 0);
        return;
    }
    assert_eq!(ids(), ["m-a", "m-b"]);
    seed_policy(
        &state.world,
        policy_catalog(&[("grok", "m-b")]),
        JsonValue::Null,
        None,
    );
    assert_eq!(ids(), ["m-b"]);
    state
        .world
        .records
        .lock()
        .unwrap()
        .remove(&("model-policy".into(), "policy".into()));
    assert_eq!(ids(), ["m-a", "m-b"]);
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn reviewed_discovery_runs_only_for_runtimes_the_generic_route_launches() {
    // A discovery that answers for every runtime it is asked about. The
    // catalog may only ask for runtimes it can launch through the reviewed
    // ACP route on this system; off Linux that is none of them.
    use wefton_feature_ports::models::{ModelService, SpawnCatalogEntry};
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = asked.clone();
    let service = model_catalog_service(
        Arc::new(ports()),
        Arc::new(Plugins { entries: 0 }),
        Arc::new(Isolation { sandbox: true }),
        Arc::new(Backend {
            world: Arc::new(World::default()),
        }),
    )
    .with_reviewed_discovery(Box::new(move |id| {
        seen.lock().unwrap().push(id.to_owned());
        vec![SpawnCatalogEntry {
            runtime: id.into(),
            model: format!("{id}-model"),
            cli_id: None,
            efforts: vec![],
            tier: None,
        }]
    }));
    let models: Vec<String> = service
        .spawn_model_policy()
        .unwrap()
        .catalog
        .into_iter()
        .map(|row| row.model)
        .collect();
    let catalog = service.catalog().unwrap();
    let asked = asked.lock().unwrap().clone();
    for id in &asked {
        assert!(
            wefton_contracts::acp_manifest_facts::uses_generic_acp(id),
            "{id} is not launched through the reviewed route here"
        );
    }
    if cfg!(target_os = "linux") {
        assert!(asked.iter().any(|id| id == "xai.grok"), "{asked:?}");
        assert!(models.contains(&"xai.grok-model".to_owned()), "{models:?}");
    } else {
        assert!(asked.is_empty(), "{asked:?}");
        assert!(models.is_empty() && catalog.is_empty(), "{models:?}");
        assert!(service.provider_identity("xai.grok").is_err());
        assert!(service.route("xai.grok-model").is_err());
    }
}
