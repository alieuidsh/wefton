#[path = "../../src/choice/manual_source.rs"]
mod manual_source;
#[path = "../../src/choice/manual_wire.rs"]
mod manual_wire;

use crate::u_n01_manual_choice_common::manual_fixture;

use wefton_feature_ports::model_choice::*;
use wefton_feature_ports::model_tuning::*;
use wefton_foundation::core_error::{JsonValue, canonical_body_digest};

type Fixture = (
    ProposedChoice,
    TierProjection,
    ChoiceRequest,
    TaskModelOverride,
    TuningDecision,
);

fn source_fixture() -> Option<Fixture> {
    let (mut choice, tiers, mut request) = manual_fixture()?;
    choice.task_id = Some("task-a".into());
    request.task_id = choice.task_id.clone();
    let task_override = TaskModelOverride {
        id: "override-a".into(),
        revision: 1,
        policy_revision: 0,
        project_id: "project-a".into(),
        task_id: "task-a".into(),
        mode: OverrideMode::Model,
        tier: None,
        runtime_key: Some("runtime-a".into()),
        model: Some("model-a".into()),
        effort: None,
        actor: "human:test".into(),
        changed_at: request.proposed_at,
        event_id: "event-a".into(),
    };
    let decision = TuningDecision {
        version: 1,
        decision_id: "decision-a".into(),
        slot: TuningSlot {
            project_id: "project-a".into(),
            role: TuningRole::Worker,
            tier: Tier::Top,
        },
        task_type: TaskType::Review,
        batch: None,
        low_risk: false,
        automatic: false,
        scope_runtime: None,
        kind: DecisionKind::Keep,
        previous: None,
        chosen: Some(TuningCell {
            role: TuningRole::Worker,
            runtime_key: "runtime-a".into(),
            model: "model-a".into(),
            effort: None,
        }),
        current_changed: false,
        mode: ObjectiveMode::Money,
        compared: vec![],
        step: None,
        seed: 0,
        draws: vec![],
        reason: "reason".into(),
        actor: "agent:agent-a".into(),
        tuning_revision: 0,
        decided_at: request.proposed_at,
        event_id: "event-a".into(),
    };
    Some((choice, tiers, request, task_override, decision))
}

fn set_id(choice: &mut ProposedChoice) -> Option<()> {
    let body = manual_wire::body(choice)?;
    let (_, digest) = canonical_body_digest(&body).ok()?;
    choice.choice_id = format!("pc_{digest}");
    Some(())
}

fn context(request: &mut ChoiceRequest, origin: ChoiceOrigin, pin: Option<&str>) -> bool {
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.origin = origin;
    snapshot.tuning_pin_event_id = pin.map(str::to_string);
    let Ok(valid) = validate_routing_snapshot(snapshot) else {
        return false;
    };
    request.routing_context = valid;
    true
}

fn source_error(result: Result<(), wefton_foundation::core_error::WeftonError>) -> bool {
    matches!(result, Err(error) if error.code == wefton_foundation::core_error::ErrorCode::InvalidInput
        && error.message == "Invalid choice source"
        && error.details == std::collections::BTreeMap::from([("reason".into(),
        JsonValue::String("choice_source_invalid".into()))]))
}

#[test]
fn manual_source_provenance_table() {
    let fixture = source_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request, task_override, decision)) = fixture else {
        return;
    };
    assert!(13_usize == (0..13).len(), "case count");
    for case in 0..13 {
        let mut choice = base.clone();
        let mut current = request.clone();
        let mut tuned = decision.clone();
        let mut override_arg = None;
        let mut tuned_arg = None;
        match case {
            0 => {
                choice.selection_source = SelectionSource::RetainedF3;
                assert!(context(&mut current, ChoiceOrigin::F3, None));
            }
            1 | 2 => {
                choice.selection_source = SelectionSource::HumanTask;
                choice.override_ref = Some("override-a".into());
                override_arg = Some(&task_override);
            }
            3..=11 => {
                choice.selection_source = SelectionSource::Tuned;
                choice.evidence_refs.push("decision-a".into());
                if case >= 9 {
                    tuned.kind = DecisionKind::Pinned;
                    choice.evidence_refs.push("pin-a".into());
                    assert!(context(&mut current, ChoiceOrigin::Explicit, Some("pin-a")));
                }
                tuned_arg = Some(&tuned);
            }
            _ => {
                choice.selection_source = SelectionSource::UntieredFallback;
                choice.tier_reason = Some("classification_unavailable".into());
                current.tier_reason = choice.tier_reason.clone();
            }
        }
        assert!(set_id(&mut choice).is_some());
        assert!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice,
                &tiers,
                &current,
                override_arg,
                tuned_arg
            )
            .is_ok(),
            "control {case}"
        );
        assert!(matches!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice,
                &tiers,
                &current,
                override_arg,
                tuned_arg
            ),
            Ok(())
        ));
        let mut bad = choice.clone();
        let mut bad_request = current.clone();
        let mut bad_tuned = tuned.clone();
        let mut bad_override = override_arg;
        let mut supply_tuned = tuned_arg.is_some();
        match case {
            0 => assert!(context(&mut bad_request, ChoiceOrigin::Explicit, None)),
            1 => bad.override_ref = None,
            2 => bad_override = None,
            3 => supply_tuned = false,
            4 => bad_tuned.chosen = None,
            5 => {
                if let Some(chosen) = bad_tuned.chosen.as_mut() {
                    chosen.runtime_key = "other".into()
                }
            }
            6 => {
                if let Some(chosen) = bad_tuned.chosen.as_mut() {
                    chosen.model = "other".into()
                }
            }
            7 => {
                if let Some(chosen) = bad_tuned.chosen.as_mut() {
                    chosen.effort = Some("other".into())
                }
            }
            8 => bad.evidence_refs.retain(|value| value != "decision-a"),
            9 => assert!(context(&mut bad_request, ChoiceOrigin::Explicit, None)),
            10 => assert!(context(
                &mut bad_request,
                ChoiceOrigin::Explicit,
                Some("decision-a")
            )),
            11 => assert!(context(
                &mut bad_request,
                ChoiceOrigin::Explicit,
                Some("pin-b")
            )),
            _ => {
                bad.tier_reason = Some("other".into());
                bad_request.tier_reason = bad.tier_reason.clone();
            }
        }
        assert!(set_id(&mut bad).is_some());
        assert!(
            source_error(wefton_model_rules::choice::validate_proposed_choice(
                &bad,
                &tiers,
                &bad_request,
                bad_override,
                if supply_tuned { Some(&bad_tuned) } else { None }
            )),
            "refusal {case}"
        );
    }
}

#[test]
fn choice_delegation_forwards_override_and_tuning() {
    let fixture = source_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, request, task_override, decision)) = fixture else {
        return;
    };
    choice.selection_source = SelectionSource::HumanTask;
    choice.override_ref = Some("override-a".into());
    assert!(set_id(&mut choice).is_some());
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            Some(&task_override),
            None
        )
        .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            Some(&task_override),
            None
        ),
        Ok(())
    ));
    assert!(source_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
    ));
    choice.selection_source = SelectionSource::Tuned;
    choice.override_ref = None;
    choice.evidence_refs.push("decision-a".into());
    assert!(set_id(&mut choice).is_some());
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            None,
            Some(&decision)
        )
        .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            None,
            Some(&decision)
        ),
        Ok(())
    ));
    assert!(source_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
    ));
}

fn exact_error(
    result: Result<(), wefton_foundation::core_error::WeftonError>,
    reason: &str,
    message: &str,
) -> bool {
    matches!(result, Err(error)
    if error.code == wefton_foundation::core_error::ErrorCode::InvalidInput
    && error.message == message
    && error.details == std::collections::BTreeMap::from([(
        "reason".into(), JsonValue::String(reason.into())
    )]))
}

#[test]
fn product_retained_requires_retained_origin() {
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, mut request)) = fixture else {
        return;
    };
    choice.selection_source = SelectionSource::ProductRetained;
    choice.choice_id = "pc_13cb3535e6ebe3ed8cda420b571be53a28ae4deb32085aa0bcff281c73e1e184".into();
    assert!(exact_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "choice_source_invalid",
        "Invalid choice source"
    ));
    assert!(context(&mut request, ChoiceOrigin::Review, None));
    choice.tier_reason = Some("retained_review_choice".into());
    assert!(set_id(&mut choice).is_some());
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    assert!(context(&mut request, ChoiceOrigin::Queued, None));
    choice.tier_reason = Some("retained_queued_choice".into());
    assert!(set_id(&mut choice).is_some());
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
}
#[test]
fn human_dispatch_precedes_leader_tier_demand() {
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, mut request)) = fixture else {
        return;
    };
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.human_dimensions.push(ChoiceDimension::Model);
    let valid = validate_routing_snapshot(snapshot);
    assert!(valid.is_ok());
    let Ok(valid) = valid else { return };
    request.routing_context = valid;
    choice.selection_source = SelectionSource::HumanDispatch;
    choice.requested.task_type = Some(TaskType::Review);
    choice.requested.require_tier = true;
    request.requested = choice.requested.clone();
    choice.recommended_tier = Some(Tier::Top);
    choice.choice_id = "pc_3114c555199c7ac2d0489266bc1a1e28412fd6680c5968632597cdfae024179d".into();
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    choice.selection_source = SelectionSource::LeaderExplicit;
    assert!(exact_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "tier_reason_required",
        "Tier reason required"
    ));
}

#[test]
fn generated_tuned_reason_requires_tuned_source() {
    let fixture = source_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, request, _, decision)) = fixture else {
        return;
    };
    choice.selection_source = SelectionSource::Tuned;
    choice.tier_reason = Some("tuned:decision-a".into());
    choice.evidence_refs.push("decision-a".into());
    assert!(set_id(&mut choice).is_some());
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            None,
            Some(&decision)
        ),
        Ok(())
    ));
    choice.selection_source = SelectionSource::Legacy;
    assert!(set_id(&mut choice).is_some());
    assert!(exact_error(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            None,
            Some(&decision)
        ),
        "choice_request_mismatch",
        "Choice differs from request"
    ));
}
#[test]
fn ordinary_sources_keep_manual_path() {
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request)) = fixture else {
        return;
    };
    let sources = [
        SelectionSource::LeaderExplicit,
        SelectionSource::TaskMap,
        SelectionSource::Legacy,
    ];
    assert!(sources.len() == 3);
    for source in sources {
        let mut choice = base.clone();
        choice.selection_source = source;
        assert!(set_id(&mut choice).is_some());
        assert!(matches!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &request, None, None
            ),
            Ok(())
        ));
    }
}

#[test]
fn tier_only_human_task_has_no_runtime_selection() {
    let fixture = source_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, mut request, mut task_override, _)) = fixture else {
        return;
    };
    choice.selection_source = SelectionSource::HumanTask;
    choice.override_ref = Some("override-a".into());
    choice.recommended_tier = Some(Tier::Top);
    task_override.mode = OverrideMode::Tier;
    task_override.tier = Some(Tier::Top);
    task_override.runtime_key = None;
    task_override.model = None;
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.automatic = Some(AutomaticScope {
        project_id: request.project_id.clone(),
        agent_id: request.agent_id.clone(),
        runtime_key: "runtime-a".into(),
    });
    snapshot.role = Some(RoutingRole::Author);
    snapshot.decision_revision = Some(1);
    let valid = validate_routing_snapshot(snapshot);
    assert!(valid.is_ok());
    let Ok(valid) = valid else { return };
    request.routing_context = valid;
    assert!(set_id(&mut choice).is_some());
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            Some(&task_override),
            None
        ),
        Ok(())
    ));
}

#[test]
fn task_f3_and_tuned_precede_tier_demand() {
    let fixture = source_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request, task_override, decision)) = fixture else {
        return;
    };
    let sources = [
        SelectionSource::HumanTask,
        SelectionSource::RetainedF3,
        SelectionSource::Tuned,
    ];
    assert!(sources.len() == 3);
    for source in sources {
        let mut choice = base.clone();
        let mut request = request.clone();
        choice.requested.task_type = Some(TaskType::Review);
        choice.requested.require_tier = true;
        request.requested = choice.requested.clone();
        choice.recommended_tier = Some(Tier::Top);
        choice.selection_source = source.clone();
        let mut override_arg = None;
        let mut tuned_arg = None;
        match source {
            SelectionSource::HumanTask => {
                choice.override_ref = Some("override-a".into());
                override_arg = Some(&task_override);
            }
            SelectionSource::RetainedF3 => assert!(context(&mut request, ChoiceOrigin::F3, None)),
            SelectionSource::Tuned => {
                choice.evidence_refs.push("decision-a".into());
                tuned_arg = Some(&decision);
            }
            _ => return,
        }
        assert!(set_id(&mut choice).is_some());
        assert!(matches!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice,
                &tiers,
                &request,
                override_arg,
                tuned_arg
            ),
            Ok(())
        ));
    }
}

fn human_task_binding_mismatch(field: &str) -> bool {
    let fixture = source_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, request, mut binding, _)) = fixture else {
        return false;
    };
    choice.selection_source = SelectionSource::HumanTask;
    choice.override_ref = Some(binding.id.clone());
    assert!(set_id(&mut choice).is_some());
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            Some(&binding),
            None
        ),
        Ok(())
    ));
    match field {
        "ref" => {
            choice.override_ref = Some("wrong-override".into());
            assert!(set_id(&mut choice).is_some());
        }
        "project" => binding.project_id = "other".into(),
        "task" => binding.task_id = "other".into(),
        "runtime" => binding.runtime_key = Some("other".into()),
        _ => unreachable!(),
    }
    assert!(exact_error(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            Some(&binding),
            None
        ),
        "human_override_conflict",
        "Human override conflict"
    ));
    true
}

#[test]
fn human_task_reference_binding_conflict() {
    assert!(human_task_binding_mismatch("ref"));
}
#[test]
fn human_task_project_binding_conflict() {
    assert!(human_task_binding_mismatch("project"));
}
#[test]
fn human_task_task_binding_conflict() {
    assert!(human_task_binding_mismatch("task"));
}
#[test]
fn human_task_runtime_binding_conflict() {
    assert!(human_task_binding_mismatch("runtime"));
}
