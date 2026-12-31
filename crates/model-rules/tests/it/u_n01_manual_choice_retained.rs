fn manual_fixture() -> Option<(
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
fn u4_legacy_v1_golden() {
    let golden = r#"{"actor":"agent:lead","classification_reason":null,"effective":{"catalog_identity_reason":"not_in_catalog_legacy","cli_id":null,"effort":null,"model":"model-x","runtime_key":"rt-a","task_type":null,"tier":null},"evidence_refs":["no_tier_evidence"],"gate_outcomes":[],"map_version":1,"override_ref":null,"policy_revision":0,"project_id":"p1","proposed_at":"2026-11-14T00:00:00.000Z","recommended_tier":null,"registry_revision":"absent","requested":{"effort":null,"model":"model-x","require_tier":false,"runtime_key":"rt-a","task_class":null,"task_type":null,"tier":null},"run_id":null,"selection_source":"legacy","stage":"proposed","task_id":null,"tier_reason":null,"version":1}"#;
    assert_eq!(golden.len(), 677);
    let (choice, tiers, request) = manual_fixture().expect("fixture");
    let actual = wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
        .expect("selected");
    let expected = wefton_feature_ports::model_choice::ChoiceSelection {
        outcome: wefton_feature_ports::model_choice::ChoiceOutcome::Selected(Box::new(choice)),
        warnings: vec![],
        candidates: vec![],
        notices: vec![],
    };
    assert_eq!(actual, expected);
}

#[test]
fn u4_complete_body_identity() {
    let (mut expected, tiers, mut request) = manual_fixture().expect("fixture");
    request.task_id = Some("t1".into());
    expected.task_id = request.task_id.clone();
    expected.choice_id =
        "pc_253b7da89fc0f6b90d1bbf2162cdf5088bf6331b98c788ce7b839e03b59f9dd7".into();
    let actual = wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
        .expect("selected");
    assert_eq!(
        actual,
        wefton_feature_ports::model_choice::ChoiceSelection {
            outcome: wefton_feature_ports::model_choice::ChoiceOutcome::Selected(Box::new(
                expected
            )),
            warnings: vec![],
            candidates: vec![],
            notices: vec![],
        }
    );
}

#[test]
fn u4_deterministic_revision_bound() {
    let (_, mut tiers, request) = manual_fixture().expect("fixture");
    let first = wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
        .expect("selected");
    let second = wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
        .expect("selected");
    assert_eq!(first, second);
    tiers.policy_revision = 1;
    let changed = wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
        .expect("selected");
    assert_ne!(first, changed);
    let (mut expected, _, _) = manual_fixture().expect("fixture");
    let base = wefton_feature_ports::model_choice::ChoiceSelection {
        outcome: wefton_feature_ports::model_choice::ChoiceOutcome::Selected(Box::new(
            expected.clone(),
        )),
        warnings: vec![],
        candidates: vec![],
        notices: vec![],
    };
    assert_eq!(first, base);
    expected.policy_revision = 1;
    expected.choice_id =
        "pc_e4989e23baea6514e7d03a7ea3150e659b79e262fe861a8047020971c263e304".into();
    let revised = wefton_feature_ports::model_choice::ChoiceSelection {
        outcome: wefton_feature_ports::model_choice::ChoiceOutcome::Selected(Box::new(expected)),
        warnings: vec![],
        candidates: vec![],
        notices: vec![],
    };
    assert_eq!(changed, revised);
}

#[test]
fn golden_published_bytes_digest() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue, canonical_body_digest};
    fn convert(value: serde_json::Value) -> JsonValue {
        match value {
            serde_json::Value::Null => JsonValue::Null,
            serde_json::Value::Bool(v) => JsonValue::Bool(v),
            serde_json::Value::Number(v) => {
                JsonValue::Number(JsonNumber::Unsigned(v.as_u64().expect("integer")))
            }
            serde_json::Value::String(v) => JsonValue::String(v),
            serde_json::Value::Array(v) => JsonValue::Array(v.into_iter().map(convert).collect()),
            serde_json::Value::Object(v) => {
                JsonValue::Object(v.into_iter().map(|(k, v)| (k, convert(v))).collect())
            }
        }
    }
    let golden = r#"{"actor":"agent:lead","classification_reason":null,"effective":{"catalog_identity_reason":"not_in_catalog_legacy","cli_id":null,"effort":null,"model":"model-x","runtime_key":"rt-a","task_type":null,"tier":null},"evidence_refs":["no_tier_evidence"],"gate_outcomes":[],"map_version":1,"override_ref":null,"policy_revision":0,"project_id":"p1","proposed_at":"2026-11-14T00:00:00.000Z","recommended_tier":null,"registry_revision":"absent","requested":{"effort":null,"model":"model-x","require_tier":false,"runtime_key":"rt-a","task_class":null,"task_type":null,"tier":null},"run_id":null,"selection_source":"legacy","stage":"proposed","task_id":null,"tier_reason":null,"version":1}"#;
    let (bytes, digest) =
        canonical_body_digest(&convert(serde_json::from_str(golden).expect("JSON")))
            .expect("canonical");
    assert_eq!(bytes, golden.as_bytes());
    assert_eq!(
        digest,
        "daeef9a1f10913525df3fc466b1000826f4a20de144722fe47895a23b9a69b21"
    );
}

#[test]
fn u4_default_and_api_retained() {
    use wefton_feature_ports::model_choice::*;
    for (annotation, digest, default) in [
        (
            "runtime_default",
            "3744ea6e35bbd6c76578c148873bee8196e0a1abaecfb7eec75a62c0a212c498",
            true,
        ),
        (
            "api_route",
            "a3ae0da53cb4edb9de9b9a6e8158f61c09ef3c6e4874be4d86515eef0865a3bf",
            false,
        ),
    ] {
        let (mut expected, tiers, mut request) = manual_fixture().expect("fixture");
        let mut snapshot = routing_snapshot(&request.routing_context).clone();
        snapshot.retained.catalog_identity_reason = Some(annotation.into());
        if default {
            snapshot.retained.model = None;
            request.requested.model = None;
        }
        request.routing_context = validate_routing_snapshot(snapshot.clone()).expect("snapshot");
        expected.effective = snapshot.retained;
        expected.requested = request.requested.clone();
        expected.choice_id = format!("pc_{digest}");
        let actual =
            wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
                .expect("selected");
        assert_eq!(
            actual,
            ChoiceSelection {
                outcome: ChoiceOutcome::Selected(Box::new(expected)),
                warnings: vec![],
                candidates: vec![],
                notices: vec![]
            }
        );
    }
}

#[test]
fn u4_canonical_time_edges() {
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_feature_ports::model_choice::*;
    let (mut expected, mut tiers, mut request) = manual_fixture().expect("fixture");
    request.proposed_at = UNIX_EPOCH - Duration::from_nanos(100);
    tiers.policy_revision = 9_007_199_254_740_991;
    expected.proposed_at = request.proposed_at;
    expected.policy_revision = tiers.policy_revision;
    expected.choice_id =
        "pc_d502c13697cd0594fc8be652aebf2b94e1ed0ec48f710707dcd50511afe9dab2".into();
    let actual = wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
        .expect("selected");
    assert_eq!(
        actual,
        ChoiceSelection {
            outcome: ChoiceOutcome::Selected(Box::new(expected.clone())),
            warnings: vec![],
            candidates: vec![],
            notices: vec![]
        }
    );
    request.proposed_at = UNIX_EPOCH + Duration::from_nanos(100);
    tiers.policy_revision = 0;
    expected.proposed_at = request.proposed_at;
    expected.policy_revision = 0;
    expected.choice_id =
        "pc_144545a24b5fae4b56d5abe20c9f618d9c030310cd2c7b7e6169a6ef68feb39f".into();
    let actual = wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
        .expect("selected");
    assert_eq!(
        actual,
        ChoiceSelection {
            outcome: ChoiceOutcome::Selected(Box::new(expected)),
            warnings: vec![],
            candidates: vec![],
            notices: vec![]
        }
    );
    tiers.policy_revision = 9_007_199_254_740_992;
    let error = wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
        .expect_err("out of range");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "choice_shape_invalid".into()
        ))
    );
}

#[test]
fn u4_missing_task_type() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (_, tiers, mut request) = manual_fixture().expect("fixture");
    request.requested.require_tier = true;
    let error = wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
        .expect_err("type required");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("task_type_invalid".into()))
    );
    request.requested.require_tier = false;
    let (choice, _, _) = manual_fixture().expect("fixture");
    let expected = wefton_feature_ports::model_choice::ChoiceSelection {
        outcome: wefton_feature_ports::model_choice::ChoiceOutcome::Selected(Box::new(choice)),
        warnings: vec![],
        candidates: vec![],
        notices: vec![],
    };
    assert_eq!(
        wefton_model_rules::choice::select_choice(&request, &tiers, &[], &[], None, None)
            .expect("control"),
        expected
    );
    let (mut retained, projection, gates) = retained_fixture(false);
    let mut snapshot =
        wefton_feature_ports::model_choice::routing_snapshot(&retained.routing_context).clone();
    retained.requested.task_type = None;
    snapshot.retained.task_type = None;
    retained.routing_context =
        wefton_feature_ports::model_choice::validate_routing_snapshot(snapshot).expect("snapshot");
    retained.requested.require_tier = true;
    check_reason(
        &run_retained(&retained, &projection, &gates).expect_err("retained demand"),
        "task_type_invalid",
    );
    retained.requested.require_tier = false;
    let expected = expected_retained(
        &retained,
        &projection,
        ready_candidates(&gates),
        wefton_feature_ports::model_choice::SelectionSource::Legacy,
        None,
        vec![],
    );
    assert_eq!(
        run_retained(&retained, &projection, &gates).expect("retained control"),
        expected
    );
}

#[test]
fn u4_snapshot_contract_edges() {
    use wefton_feature_ports::model_choice::*;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (_, _, request) = manual_fixture().expect("fixture");
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.version = 2;
    let error = validate_routing_snapshot(snapshot.clone()).expect_err("version");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("routing_snapshot_version".into()))
    );
    snapshot.version = 1;
    let candidate = RoutingCandidate {
        identity: RoutingIdentity {
            runtime_key: "rt-a".into(),
            model: Some("model-x".into()),
        },
        listing_revision: None,
        available: None,
        channel: None,
        channel_revision: None,
        vendor: None,
        efforts: None,
        effort_required: false,
        tier_provenance: None,
        prices_complete: false,
        sample_only: false,
        rank: 0,
        research_task_id: None,
    };
    snapshot.candidates = vec![candidate.clone(), candidate];
    let error = validate_routing_snapshot(snapshot).expect_err("duplicate candidate");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("routing_snapshot_invalid".into()))
    );
    let (choice, tiers, request) = manual_fixture().expect("legacy fixture");
    fn legacy_external() -> Option<RoutingSnapshotV1> {
        None
    }
    let external = legacy_external();
    let adapted = external.unwrap_or_else(|| routing_snapshot(&request.routing_context).clone());
    let owner = ScriptedOwner {
        snapshot: adapted,
        error: None,
        tiers: tiers.clone(),
        gates: vec![],
        dispatches: std::sync::atomic::AtomicUsize::new(0),
        calls: std::sync::Mutex::new(vec![]),
    };
    let expected = ChoiceSelection {
        outcome: ChoiceOutcome::Selected(Box::new(choice)),
        warnings: vec![],
        candidates: vec![],
        notices: vec![],
    };
    assert_eq!(
        owner
            .select(&request, &tiers, &[], &[], None)
            .expect("adapted"),
        expected
    );
}

#[test]
fn candidate_gate_scope_control() {
    use std::time::Duration;
    use wefton_feature_ports::model_choice::*;
    let (choice, tiers, mut request) = manual_fixture().expect("fixture");
    let identity = RoutingIdentity {
        runtime_key: "rt-a".into(),
        model: Some("model-y".into()),
    };
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.candidates.push(RoutingCandidate {
        identity: identity.clone(),
        listing_revision: None,
        available: None,
        channel: None,
        channel_revision: None,
        vendor: None,
        efforts: None,
        effort_required: false,
        tier_provenance: None,
        prices_complete: false,
        sample_only: false,
        rank: 0,
        research_task_id: None,
    });
    snapshot.gate_expectations.push(ChoiceGateExpectation {
        identity: identity.clone(),
        binding_id: "bind-1".into(),
        request_scope: "scope-1".into(),
        gate: GateKind::Quota,
        owner: "gate-owner".into(),
        revision: 7,
    });
    request.routing_context = validate_routing_snapshot(snapshot).expect("snapshot");
    let gate = Gate {
        gate: GateKind::Quota,
        owner: "gate-owner".into(),
        revision: 7,
        outcome: GateOutcome::Pass,
        project_id: request.project_id.clone(),
        actor: request.actor.clone(),
        runtime_key: "rt-a".into(),
        canonical_model_id: Some("model-y".into()),
        binding_id: "bind-1".into(),
        task_id: None,
        request_scope: "scope-1".into(),
        record_id: "gate-quota".into(),
        evaluation_id: request.evaluation_id.clone(),
        observed_at: request.proposed_at,
        valid_until: request.proposed_at + Duration::from_secs(1),
        reason: "ok".into(),
        reset_at: None,
    };
    let expected = |status, gates, missing| ChoiceSelection {
        outcome: ChoiceOutcome::Selected(Box::new(choice.clone())),
        warnings: vec![],
        candidates: vec![ChoiceCandidate {
            identity: identity.clone(),
            tier: None,
            status,
            gates,
            missing_gates: missing,
        }],
        notices: vec![],
    };
    let select = |g: &Gate| {
        wefton_model_rules::choice::select_choice(
            &request,
            &tiers,
            &[],
            std::slice::from_ref(g),
            None,
            None,
        )
        .expect("selected")
    };
    assert_eq!(
        select(&gate),
        expected(ChoiceCandidateStatus::Eligible, vec![gate.clone()], vec![])
    );
    let mut held = gate.clone();
    held.outcome = GateOutcome::Held;
    assert_eq!(
        select(&held),
        expected(ChoiceCandidateStatus::Unavailable, vec![held], vec![])
    );
    let mut expired = gate;
    expired.valid_until = request.proposed_at;
    assert_eq!(
        select(&expired),
        expected(
            ChoiceCandidateStatus::Unknown,
            vec![],
            vec![GateKind::Quota]
        )
    );
}

fn retained_fixture(
    explicit: bool,
) -> (
    wefton_feature_ports::model_choice::ChoiceRequest,
    wefton_feature_ports::model_choice::TierProjection,
    Vec<wefton_feature_ports::model_choice::Gate>,
) {
    use std::time::Duration;
    use wefton_feature_ports::model_choice::*;
    let (_, mut tiers, mut request) = manual_fixture().expect("fixture");
    request.task_id = Some("t1".into());
    request.requested.task_type = Some(TaskType::Review);
    if !explicit {
        request.requested.model = None;
    }
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.retained.task_type = Some(TaskType::Review);
    snapshot.retained.tier = Some(Tier::Working);
    snapshot.retained.cli_id = Some("x".into());
    snapshot.retained.catalog_identity_reason = None;
    tiers.policy_revision = 8;
    tiers.registry_revision = "r1".into();
    let mut gates = Vec::new();
    for (model, cli, tier) in [("model-x", "x", Tier::Working), ("model-y", "y", Tier::Top)] {
        tiers.rows.push(TierRow {
            runtime_key: "rt-a".into(),
            canonical_model_id: model.into(),
            cli_id: cli.into(),
            effective_tier: Some(tier),
            untiered_reason: None,
            effective_source: EffectiveTierSource::Human,
            evidence: None,
            classification_override: None,
            conflicts: vec![],
            catalog_state: CatalogState::Listed,
        });
        let identity = RoutingIdentity {
            runtime_key: "rt-a".into(),
            model: Some(model.into()),
        };
        snapshot.candidates.push(RoutingCandidate {
            identity: identity.clone(),
            listing_revision: Some(3),
            available: Some(true),
            channel: Some(LaunchChannel::SubscriptionLogin),
            channel_revision: Some(4),
            vendor: Some("vendor-1".into()),
            efforts: Some(RoutingEffortEvidence {
                levels: vec![],
                source: RoutingEffortSource::Cli,
                observed_at: request.proposed_at,
                current: None,
                role_default: None,
            }),
            effort_required: false,
            tier_provenance: None,
            prices_complete: true,
            sample_only: false,
            rank: 0,
            research_task_id: None,
        });
        for (kind, name) in [
            (GateKind::Authority, "authority"),
            (GateKind::BindingValidity, "binding_validity"),
            (GateKind::ModelValidity, "model_validity"),
            (GateKind::Sensitivity, "sensitivity"),
            (GateKind::Session, "session"),
            (GateKind::Quota, "quota"),
            (GateKind::Budget, "budget"),
            (GateKind::ReviewDiversity, "review_diversity"),
        ] {
            snapshot.gate_expectations.push(ChoiceGateExpectation {
                identity: identity.clone(),
                binding_id: "bind-1".into(),
                request_scope: "scope-1".into(),
                gate: kind.clone(),
                owner: "gate-owner".into(),
                revision: 7,
            });
            gates.push(Gate {
                gate: kind,
                owner: "gate-owner".into(),
                revision: 7,
                outcome: GateOutcome::Pass,
                project_id: "p1".into(),
                actor: "agent:lead".into(),
                runtime_key: "rt-a".into(),
                canonical_model_id: Some(model.into()),
                binding_id: "bind-1".into(),
                task_id: Some("t1".into()),
                request_scope: "scope-1".into(),
                record_id: if model == "model-x" {
                    format!("gate-{name}")
                } else {
                    format!("gate-y-{name}")
                },
                evaluation_id: request.evaluation_id.clone(),
                observed_at: request.proposed_at,
                valid_until: request.proposed_at + Duration::from_secs(86_400),
                reason: "ok".into(),
                reset_at: None,
            });
        }
    }
    request.routing_context = validate_routing_snapshot(snapshot).expect("snapshot");
    (request, tiers, gates)
}

fn expected_retained(
    request: &wefton_feature_ports::model_choice::ChoiceRequest,
    tiers: &wefton_feature_ports::model_choice::TierProjection,
    candidates: Vec<wefton_feature_ports::model_choice::ChoiceCandidate>,
    source: wefton_feature_ports::model_choice::SelectionSource,
    reason: Option<&str>,
    warnings: Vec<wefton_feature_ports::model_choice::ChoiceWarning>,
) -> wefton_feature_ports::model_choice::ChoiceSelection {
    use sha2::{Digest, Sha256};
    use wefton_feature_ports::model_choice::*;
    let selected = &candidates[0].gates;
    let gate_json: Vec<_> = selected.iter().map(|g| {
        let kind = match g.gate { GateKind::Authority => "authority", GateKind::BindingValidity => "binding_validity", GateKind::ModelValidity => "model_validity", GateKind::Sensitivity => "sensitivity", GateKind::Session => "session", GateKind::Quota => "quota", GateKind::Budget => "budget", GateKind::ReviewDiversity => "review_diversity" };
        let outcome = match g.outcome { GateOutcome::Pass => "pass", GateOutcome::Held => "held", GateOutcome::Refused => "refused", GateOutcome::Unknown => "unknown", GateOutcome::NotApplicable => "not_applicable" };
        serde_json::json!({"gate":kind,"owner":g.owner,"revision":g.revision,"outcome":outcome,"project_id":g.project_id,"actor":g.actor,"runtime_key":g.runtime_key,"canonical_model_id":g.canonical_model_id,"binding_id":g.binding_id,"task_id":g.task_id,"request_scope":g.request_scope,"record_id":g.record_id,"evaluation_id":g.evaluation_id,"observed_at":"2026-11-14T00:00:00.000Z","valid_until":"2026-11-15T00:00:00.000Z","reason":g.reason,"reset_at":null})
    }).collect();
    let (wire_source, wire_reason) = match source {
        SelectionSource::LeaderExplicit => ("leader_explicit", reason),
        SelectionSource::TaskMap => ("task_map", reason),
        SelectionSource::UntieredFallback => ("untiered_fallback", reason),
        SelectionSource::ProductRetained => ("product_retained", reason),
        SelectionSource::RetainedF3 => ("retained_f3", reason),
        SelectionSource::Legacy => ("legacy", reason),
        _ => panic!("fixture source"),
    };
    let task = match request.requested.task_type {
        Some(TaskType::Review) => Some("review"),
        Some(TaskType::CodeFix) => Some("code_fix"),
        None => None,
        _ => panic!("fixture task"),
    };
    let recommendation = task.map(|value| if value == "review" { "top" } else { "working" });
    let body = serde_json::json!({"actor":"agent:lead","classification_reason":null,
        "effective":{"catalog_identity_reason":null,"cli_id":"x","effort":request.requested.effort,"model":"model-x","runtime_key":"rt-a","task_type":task,"tier":"working"},
        "evidence_refs":[],"gate_outcomes":gate_json,"map_version":1,"override_ref":null,"policy_revision":8,"project_id":"p1","proposed_at":"2026-11-14T00:00:00.000Z","recommended_tier":recommendation,"registry_revision":"r1",
        "requested":{"effort":request.requested.effort,"model":request.requested.model,"require_tier":request.requested.require_tier,"runtime_key":"rt-a","task_class":request.requested.task_class,"task_type":task,"tier":null},
        "run_id":null,"selection_source":wire_source,"stage":"proposed","task_id":"t1","tier_reason":wire_reason,"version":1});
    let digest: String = Sha256::digest(serde_json::to_vec(&body).expect("fixture JSON"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let choice = ProposedChoice {
        version: 1,
        choice_id: format!("pc_{digest}"),
        stage: ProposedStage::Proposed,
        project_id: "p1".into(),
        task_id: Some("t1".into()),
        run_id: None,
        requested: request.requested.clone(),
        effective: routing_snapshot(&request.routing_context).retained.clone(),
        recommended_tier: recommendation.map(|value| {
            if value == "top" {
                Tier::Top
            } else {
                Tier::Working
            }
        }),
        classification_reason: None,
        tier_reason: reason.map(str::to_owned),
        selection_source: source,
        override_ref: None,
        actor: "agent:lead".into(),
        policy_revision: tiers.policy_revision,
        map_version: 1,
        registry_revision: tiers.registry_revision.clone(),
        evidence_refs: vec![],
        gate_outcomes: selected.clone(),
        proposed_at: request.proposed_at,
    };
    ChoiceSelection {
        outcome: ChoiceOutcome::Selected(Box::new(choice)),
        warnings,
        candidates,
        notices: vec![],
    }
}

fn ready_candidates(
    gates: &[wefton_feature_ports::model_choice::Gate],
) -> Vec<wefton_feature_ports::model_choice::ChoiceCandidate> {
    use wefton_feature_ports::model_choice::*;
    ["model-x", "model-y"]
        .into_iter()
        .enumerate()
        .map(|(i, model)| {
            let mut own: Vec<_> = gates
                .iter()
                .filter(|g| g.canonical_model_id.as_deref() == Some(model))
                .cloned()
                .collect();
            own.sort_by_key(|g| match g.gate {
                GateKind::Authority => "authority",
                GateKind::BindingValidity => "binding_validity",
                GateKind::Budget => "budget",
                GateKind::ModelValidity => "model_validity",
                GateKind::Quota => "quota",
                GateKind::ReviewDiversity => "review_diversity",
                GateKind::Sensitivity => "sensitivity",
                GateKind::Session => "session",
            });
            ChoiceCandidate {
                identity: RoutingIdentity {
                    runtime_key: "rt-a".into(),
                    model: Some(model.into()),
                },
                tier: Some(if i == 0 { Tier::Working } else { Tier::Top }),
                status: ChoiceCandidateStatus::Eligible,
                gates: own,
                missing_gates: vec![],
            }
        })
        .collect()
}

fn run_retained(
    request: &wefton_feature_ports::model_choice::ChoiceRequest,
    tiers: &wefton_feature_ports::model_choice::TierProjection,
    gates: &[wefton_feature_ports::model_choice::Gate],
) -> Result<
    wefton_feature_ports::model_choice::ChoiceSelection,
    wefton_foundation::core_error::WeftonError,
> {
    wefton_model_rules::choice::select_choice(request, tiers, &[], gates, None, None)
}
fn check_reason(error: &wefton_foundation::core_error::WeftonError, reason: &str) {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(reason.into()))
    );
}
#[test]
fn u4_explicit_tier_warning() {
    use wefton_feature_ports::model_choice::*;
    let (request, tiers, gates) = retained_fixture(true);
    let expected = expected_retained(
        &request,
        &tiers,
        ready_candidates(&gates),
        SelectionSource::LeaderExplicit,
        None,
        vec![ChoiceWarning {
            code: ChoiceWarningCode::TierReasonRequired,
            detail: Some(ChoiceWarningDetail::ReasonMissing),
        }],
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("selected"),
        expected
    );
}
#[test]
fn u4_explicit_tier_demand() {
    let (mut request, tiers, gates) = retained_fixture(true);
    assert!(run_retained(&request, &tiers, &gates).is_ok());
    let expected = expected_retained(
        &request,
        &tiers,
        ready_candidates(&gates),
        wefton_feature_ports::model_choice::SelectionSource::LeaderExplicit,
        None,
        vec![wefton_feature_ports::model_choice::ChoiceWarning {
            code: wefton_feature_ports::model_choice::ChoiceWarningCode::TierReasonRequired,
            detail: Some(wefton_feature_ports::model_choice::ChoiceWarningDetail::ReasonMissing),
        }],
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("control"),
        expected
    );
    request.requested.require_tier = true;
    check_reason(
        &run_retained(&request, &tiers, &gates).expect_err("demand"),
        "tier_reason_required",
    );
    let wefton_feature_ports::model_choice::ChoiceOutcome::Selected(mut proposal) =
        expected.outcome
    else {
        panic!("control")
    };
    proposal.requested.require_tier = true;
    let direct = wefton_model_rules::choice::validate_proposed_choice(
        &proposal, &tiers, &request, None, None,
    )
    .expect_err("validator");
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect_err("demand"),
        direct
    );
}
#[test]
fn u4_retained_tier_warning() {
    use wefton_feature_ports::model_choice::*;
    let (request, tiers, gates) = retained_fixture(false);
    let expected = expected_retained(
        &request,
        &tiers,
        ready_candidates(&gates),
        SelectionSource::TaskMap,
        None,
        vec![ChoiceWarning {
            code: ChoiceWarningCode::TaskTierMismatch,
            detail: None,
        }],
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("selected"),
        expected
    );
}
#[test]
fn u4_retained_tier_demand() {
    let (mut request, tiers, gates) = retained_fixture(false);
    assert!(run_retained(&request, &tiers, &gates).is_ok());
    let expected = expected_retained(
        &request,
        &tiers,
        ready_candidates(&gates),
        wefton_feature_ports::model_choice::SelectionSource::TaskMap,
        None,
        vec![wefton_feature_ports::model_choice::ChoiceWarning {
            code: wefton_feature_ports::model_choice::ChoiceWarningCode::TaskTierMismatch,
            detail: None,
        }],
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("control"),
        expected
    );
    request.requested.require_tier = true;
    check_reason(
        &run_retained(&request, &tiers, &gates).expect_err("demand"),
        "task_tier_mismatch",
    );
}
#[test]
fn u4_classification_unavailable() {
    use wefton_feature_ports::model_choice::*;
    let (mut request, mut tiers, gates) = retained_fixture(false);
    tiers.rows.retain(|r| r.canonical_model_id != "model-y");
    let mut candidates = ready_candidates(&gates);
    candidates[1].tier = None;
    let expected = expected_retained(
        &request,
        &tiers,
        candidates,
        SelectionSource::UntieredFallback,
        Some("classification_unavailable"),
        vec![],
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("selected"),
        expected
    );
    request.requested.require_tier = true;
    check_reason(
        &run_retained(&request, &tiers, &gates).expect_err("demand"),
        "task_tier_mismatch",
    );
    let ChoiceOutcome::Selected(mut preliminary) = expected.outcome else {
        panic!("control")
    };
    preliminary.requested.require_tier = true;
    preliminary.selection_source = SelectionSource::TaskMap;
    preliminary.tier_reason = None;
    let direct = wefton_model_rules::choice::validate_proposed_choice(
        &preliminary,
        &tiers,
        &request,
        None,
        None,
    )
    .expect_err("validator");
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect_err("demand"),
        direct
    );
}

#[test]
fn u4_product_and_f3_retained() {
    use wefton_feature_ports::model_choice::*;
    for (origin, source, reason, code_fix) in [
        (
            ChoiceOrigin::Review,
            SelectionSource::ProductRetained,
            "retained_review_choice",
            false,
        ),
        (
            ChoiceOrigin::Queued,
            SelectionSource::ProductRetained,
            "retained_queued_choice",
            false,
        ),
        (
            ChoiceOrigin::F3,
            SelectionSource::RetainedF3,
            "retained_f3",
            true,
        ),
    ] {
        let (mut request, tiers, gates) = retained_fixture(false);
        let mut snapshot = routing_snapshot(&request.routing_context).clone();
        snapshot.origin = origin;
        if code_fix {
            snapshot.retained.task_type = Some(TaskType::CodeFix);
            request.requested.task_type = Some(TaskType::CodeFix);
        }
        request.routing_context = validate_routing_snapshot(snapshot).expect("snapshot");
        let expected = expected_retained(
            &request,
            &tiers,
            ready_candidates(&gates),
            source,
            Some(reason),
            vec![],
        );
        assert_eq!(
            run_retained(&request, &tiers, &gates).expect("selected"),
            expected
        );
    }
}
#[test]
fn u4_held_gate_is_retained() {
    use wefton_feature_ports::model_choice::*;
    let (request, tiers, mut gates) = retained_fixture(true);
    let quota = gates
        .iter_mut()
        .find(|g| g.canonical_model_id.as_deref() == Some("model-x") && g.gate == GateKind::Quota)
        .expect("quota");
    quota.outcome = GateOutcome::Held;
    let mut candidates = ready_candidates(&gates);
    candidates[0].status = ChoiceCandidateStatus::Unavailable;
    let expected = expected_retained(
        &request,
        &tiers,
        candidates,
        SelectionSource::LeaderExplicit,
        None,
        vec![ChoiceWarning {
            code: ChoiceWarningCode::TierReasonRequired,
            detail: Some(ChoiceWarningDetail::ReasonMissing),
        }],
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("selected"),
        expected
    );
    let mut duplicate = gates
        .iter()
        .find(|g| g.canonical_model_id.as_deref() == Some("model-x") && g.gate == GateKind::Quota)
        .expect("quota")
        .clone();
    duplicate.outcome = GateOutcome::Pass;
    duplicate.record_id = "earlier-pass".into();
    gates.insert(0, duplicate);
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("held remains decisive"),
        expected
    );
}
#[test]
fn u4_gate_evidence_matching() {
    use std::time::Duration;
    use wefton_feature_ports::model_choice::*;
    let (request, tiers, gates) = retained_fixture(true);
    let warning = || {
        vec![ChoiceWarning {
            code: ChoiceWarningCode::TierReasonRequired,
            detail: Some(ChoiceWarningDetail::ReasonMissing),
        }]
    };
    let expected = expected_retained(
        &request,
        &tiers,
        ready_candidates(&gates),
        SelectionSource::LeaderExplicit,
        None,
        warning(),
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("control"),
        expected
    );
    for variant in 0..12 {
        let mut altered = gates.clone();
        let g = altered
            .iter_mut()
            .find(|g| {
                g.canonical_model_id.as_deref() == Some("model-x") && g.gate == GateKind::Quota
            })
            .expect("quota");
        match variant {
            0 => g.valid_until = request.proposed_at,
            1 => g.runtime_key = "other".into(),
            2 => g.revision += 1,
            3 => g.evaluation_id = "other".into(),
            4 => g.project_id = "other".into(),
            5 => g.actor = "other".into(),
            6 => g.task_id = None,
            7 => g.binding_id = "other".into(),
            8 => g.request_scope = "other".into(),
            9 => g.owner = "other".into(),
            10 => g.observed_at += Duration::from_secs(1),
            11 => g.canonical_model_id = Some("other".into()),
            _ => unreachable!(),
        }
        let mut candidates = ready_candidates(&gates);
        candidates[0].gates.retain(|g| g.gate != GateKind::Quota);
        candidates[0].missing_gates = vec![GateKind::Quota];
        candidates[0].status = ChoiceCandidateStatus::Unknown;
        let expected = expected_retained(
            &request,
            &tiers,
            candidates,
            SelectionSource::LeaderExplicit,
            None,
            warning(),
        );
        assert_eq!(
            run_retained(&request, &tiers, &altered).expect("selected"),
            expected,
            "variant {variant}"
        );
    }
}

#[test]
fn u4_reason_whitespace_edges() {
    use wefton_feature_ports::model_choice::*;
    let blanks = [
        '\u{0009}', '\u{000a}', '\u{000b}', '\u{000c}', '\u{000d}', '\u{0020}', '\u{0085}',
        '\u{00a0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{2028}',
        '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}',
    ];
    let (mut request, tiers, gates) = retained_fixture(true);
    request.requested.require_tier = true;
    for blank in blanks {
        request.tier_reason = Some(blank.to_string());
        check_reason(
            &run_retained(&request, &tiers, &gates).expect_err("blank"),
            "tier_reason_required",
        );
    }
    for nonblank in ['\u{200b}', '\u{feff}'] {
        request.tier_reason = Some(nonblank.to_string());
        let expected = expected_retained(
            &request,
            &tiers,
            ready_candidates(&gates),
            SelectionSource::LeaderExplicit,
            request.tier_reason.as_deref(),
            vec![],
        );
        assert_eq!(
            run_retained(&request, &tiers, &gates).expect("selected"),
            expected
        );
    }
}
#[test]
fn u4_effort_edges() {
    use wefton_feature_ports::model_choice::*;
    let (mut request, tiers, gates) = retained_fixture(true);
    let control = expected_retained(
        &request,
        &tiers,
        ready_candidates(&gates),
        SelectionSource::LeaderExplicit,
        None,
        vec![ChoiceWarning {
            code: ChoiceWarningCode::TierReasonRequired,
            detail: Some(ChoiceWarningDetail::ReasonMissing),
        }],
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("empty effort scale with none"),
        control
    );
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.candidates[0]
        .efforts
        .as_mut()
        .expect("effort scale")
        .levels = vec!["medium".into()];
    snapshot.retained.effort = Some("medium".into());
    request.requested.effort = Some("medium".into());
    request.routing_context = validate_routing_snapshot(snapshot.clone()).expect("snapshot");
    let supported = expected_retained(
        &request,
        &tiers,
        ready_candidates(&gates),
        SelectionSource::LeaderExplicit,
        None,
        vec![ChoiceWarning {
            code: ChoiceWarningCode::TierReasonRequired,
            detail: Some(ChoiceWarningDetail::ReasonMissing),
        }],
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("supported effort"),
        supported
    );
    request.requested.effort = Some("high".into());
    snapshot.retained.effort = Some("high".into());
    request.routing_context = validate_routing_snapshot(snapshot).expect("snapshot");
    check_reason(
        &run_retained(&request, &tiers, &gates).expect_err("unsupported effort"),
        "effort_not_in_model",
    );
    let ChoiceOutcome::Selected(mut proposal) = supported.outcome else {
        panic!("control")
    };
    proposal.requested.effort = Some("high".into());
    proposal.effective.effort = Some("high".into());
    let direct = wefton_model_rules::choice::validate_proposed_choice(
        &proposal, &tiers, &request, None, None,
    )
    .expect_err("validator");
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect_err("unsupported effort"),
        direct
    );
}
#[test]
fn u4_unknown_evidence() {
    use wefton_feature_ports::model_choice::*;
    let (choice, tiers, mut request) = manual_fixture().expect("fixture");
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.candidates.push(RoutingCandidate {
        identity: RoutingIdentity {
            runtime_key: "rt-a".into(),
            model: Some("model-y".into()),
        },
        listing_revision: None,
        available: None,
        channel: None,
        channel_revision: None,
        vendor: None,
        efforts: None,
        effort_required: false,
        tier_provenance: None,
        prices_complete: false,
        sample_only: false,
        rank: 0,
        research_task_id: None,
    });
    request.routing_context = validate_routing_snapshot(snapshot).expect("snapshot");
    let expected = ChoiceSelection {
        outcome: ChoiceOutcome::Selected(Box::new(choice)),
        warnings: vec![],
        candidates: vec![ChoiceCandidate {
            identity: RoutingIdentity {
                runtime_key: "rt-a".into(),
                model: Some("model-y".into()),
            },
            tier: None,
            status: ChoiceCandidateStatus::Unknown,
            gates: vec![],
            missing_gates: vec![],
        }],
        notices: vec![],
    };
    assert_eq!(
        run_retained(&request, &tiers, &[]).expect("selected"),
        expected
    );
}

struct ScriptedOwner {
    snapshot: wefton_feature_ports::model_choice::RoutingSnapshotV1,
    error: Option<wefton_foundation::core_error::WeftonError>,
    tiers: wefton_feature_ports::model_choice::TierProjection,
    gates: Vec<wefton_feature_ports::model_choice::Gate>,
    dispatches: std::sync::atomic::AtomicUsize,
    calls: std::sync::Mutex<Vec<wefton_feature_ports::model_choice::ChoiceRequest>>,
}
impl wefton_feature_ports::model_choice::ChoiceSource for ScriptedOwner {
    fn select(
        &self,
        request: &wefton_feature_ports::model_choice::ChoiceRequest,
        _tiers: &wefton_feature_ports::model_choice::TierProjection,
        _capability: &[wefton_contracts::usage_records::RuntimeCapabilityRecord],
        _gates: &[wefton_feature_ports::model_choice::Gate],
        override_: Option<&wefton_feature_ports::model_choice::TaskModelOverride>,
    ) -> Result<
        wefton_feature_ports::model_choice::ChoiceSelection,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.lock().expect("lock").push(request.clone());
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let mut rebuilt = request.clone();
        rebuilt.routing_context =
            wefton_feature_ports::model_choice::validate_routing_snapshot(self.snapshot.clone())?;
        wefton_model_rules::choice::select_choice(
            &rebuilt,
            &self.tiers,
            &[],
            &self.gates,
            override_,
            None,
        )
    }
    fn admitted_choices(
        &self,
        _: &str,
        _: &wefton_feature_ports::model_choice::ChoiceSelector,
        _: &str,
    ) -> Result<
        Vec<wefton_feature_ports::model_choice::AdmittedChoice>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "not scripted".into(),
            details: std::collections::BTreeMap::new(),
        })
    }
}
#[test]
fn u4_owner_contract_handoff() {
    use wefton_feature_ports::model_choice::*;
    let (mut request, tiers, gates) = retained_fixture(true);
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.automatic = Some(AutomaticScope {
        project_id: "p1".into(),
        agent_id: "a1".into(),
        runtime_key: "rt-a".into(),
    });
    snapshot.task_class = Some("B".into());
    snapshot.role = Some(RoutingRole::Author);
    snapshot.decision_revision = Some(11);
    request.requested.task_class = Some("B".into());
    request.routing_context = validate_routing_snapshot(snapshot.clone()).expect("snapshot");
    let owner = ScriptedOwner {
        snapshot,
        error: None,
        tiers: tiers.clone(),
        gates: gates.clone(),
        dispatches: std::sync::atomic::AtomicUsize::new(0),
        calls: std::sync::Mutex::new(vec![]),
    };
    let expected = expected_retained(
        &request,
        &tiers,
        ready_candidates(&gates),
        SelectionSource::LeaderExplicit,
        None,
        vec![ChoiceWarning {
            code: ChoiceWarningCode::TierReasonRequired,
            detail: Some(ChoiceWarningDetail::ReasonMissing),
        }],
    );
    assert_eq!(
        run_retained(&request, &tiers, &gates).expect("direct"),
        expected
    );
    assert_eq!(
        owner
            .select(&request, &tiers, &[], &gates, None)
            .expect("owner"),
        expected
    );
    assert_eq!(
        owner.calls.lock().expect("lock").as_slice(),
        &[request.clone()]
    );
    let mut caller_tiers = tiers.clone();
    caller_tiers.policy_revision = 0;
    caller_tiers.rows.clear();
    assert_eq!(
        owner
            .select(&request, &caller_tiers, &[], &[], None)
            .expect("owner observations"),
        expected
    );
    let mut untrusted = request.clone();
    let mut caller_snapshot = routing_snapshot(&request.routing_context).clone();
    caller_snapshot.retained.model = Some("model-y".into());
    caller_snapshot.retained.cli_id = Some("y".into());
    caller_snapshot.retained.tier = Some(Tier::Top);
    untrusted.routing_context = validate_routing_snapshot(caller_snapshot).expect("caller context");
    assert_eq!(
        owner
            .select(&untrusted, &tiers, &[], &gates, None)
            .expect("owner rebuilt"),
        expected
    );
    request.requested.require_tier = true;
    let direct = run_retained(&request, &tiers, &gates).expect_err("direct refusal");
    let forwarded = owner
        .select(&request, &tiers, &[], &gates, None)
        .expect_err("forwarded refusal");
    assert_eq!(forwarded, direct);
    check_reason(&direct, "tier_reason_required");
}
#[test]
fn u4_owner_error_preserved() {
    use wefton_feature_ports::model_choice::*;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    let (request, tiers, gates) = retained_fixture(true);
    let supplied = WeftonError {
        code: ErrorCode::IoError,
        message: "scripted acquisition error".into(),
        details: std::collections::BTreeMap::new(),
    };
    let owner = ScriptedOwner {
        snapshot: routing_snapshot(&request.routing_context).clone(),
        error: Some(supplied.clone()),
        tiers: tiers.clone(),
        gates: gates.clone(),
        dispatches: std::sync::atomic::AtomicUsize::new(0),
        calls: std::sync::Mutex::new(vec![]),
    };
    assert_eq!(
        owner
            .select(&request, &tiers, &[], &gates, None)
            .expect_err("acquisition"),
        supplied
    );
    assert_eq!(owner.calls.lock().expect("lock").len(), 1);
    assert_eq!(
        owner.dispatches.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    let healthy = ScriptedOwner {
        snapshot: routing_snapshot(&request.routing_context).clone(),
        error: None,
        tiers: tiers.clone(),
        gates: gates.clone(),
        dispatches: std::sync::atomic::AtomicUsize::new(0),
        calls: std::sync::Mutex::new(vec![]),
    };
    let expected = expected_retained(
        &request,
        &tiers,
        ready_candidates(&gates),
        SelectionSource::LeaderExplicit,
        None,
        vec![ChoiceWarning {
            code: ChoiceWarningCode::TierReasonRequired,
            detail: Some(ChoiceWarningDetail::ReasonMissing),
        }],
    );
    assert_eq!(
        healthy
            .select(&request, &tiers, &[], &gates, None)
            .expect("healthy owner"),
        expected
    );
}
