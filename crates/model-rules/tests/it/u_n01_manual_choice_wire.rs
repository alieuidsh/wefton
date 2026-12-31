#[path = "../../src/choice/manual_source.rs"]
mod manual_source;
#[path = "../../src/choice/manual_wire.rs"]
mod manual_wire;

use crate::u_n01_manual_choice_common::manual_fixture;

fn gate_fixture() -> Option<(
    wefton_feature_ports::model_choice::ProposedChoice,
    wefton_feature_ports::model_choice::TierProjection,
    wefton_feature_ports::model_choice::ChoiceRequest,
)> {
    use wefton_feature_ports::model_choice::{Gate, GateKind, GateOutcome};
    let (mut choice, tiers, request) = manual_fixture()?;
    choice.gate_outcomes.push(Gate {
        gate: GateKind::Authority,
        owner: "owner".into(),
        revision: 1,
        outcome: GateOutcome::Pass,
        project_id: "project-a".into(),
        actor: "agent:agent-a".into(),
        runtime_key: "runtime-a".into(),
        canonical_model_id: Some("model-a".into()),
        binding_id: "binding".into(),
        task_id: Some("task".into()),
        request_scope: "scope".into(),
        record_id: "record".into(),
        evaluation_id: "evaluation".into(),
        observed_at: request.proposed_at,
        valid_until: request.proposed_at,
        reason: "ok".into(),
        reset_at: None,
    });
    choice.choice_id = "pc_3f66d6752177622f090ad5d62308352699c001fa9760ccc90a3934ce40e995c8".into();
    Some((choice, tiers, request))
}

fn field<'a>(
    value: &'a wefton_foundation::core_error::JsonValue,
    key: &str,
) -> Option<&'a wefton_foundation::core_error::JsonValue> {
    match value {
        wefton_foundation::core_error::JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

#[test]
fn requested_effective_optional_projection() {
    use wefton_foundation::core_error::JsonValue;
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((base, _, _)) = fixture else { return };
    let cases = [false, true];
    assert!(cases.len() == 2);
    for present in cases {
        let mut choice = base.clone();
        let option = present.then(|| "value".to_string());
        choice.requested.task_type =
            present.then_some(wefton_feature_ports::model_choice::TaskType::Review);
        choice.requested.tier = present.then_some(wefton_feature_ports::model_choice::Tier::Top);
        choice.effective.task_type = choice.requested.task_type.clone();
        choice.effective.tier = choice.requested.tier.clone();
        choice.requested.runtime_key = option.clone();
        choice.requested.model = option.clone();
        choice.requested.effort = option.clone();
        choice.requested.task_class = option.clone();
        choice.effective.model = option.clone();
        choice.effective.cli_id = option.clone();
        choice.effective.catalog_identity_reason = option.clone();
        choice.effective.effort = option;
        let body = manual_wire::body(&choice);
        assert!(body.is_some());
        let Some(body) = body else { return };
        let expected = if present {
            JsonValue::String("value".into())
        } else {
            JsonValue::Null
        };
        let groups = ["requested", "effective"];
        assert!(groups.len() == 2);
        for group in groups {
            let projected = field(&body, group);
            assert!(projected.is_some());
            let Some(projected) = projected else { return };
            let fields = [("task_type", "review"), ("tier", "top")];
            assert!(fields.len() == 2);
            for (key, text) in fields {
                let value = if present {
                    JsonValue::String(text.into())
                } else {
                    JsonValue::Null
                };
                assert_eq!(field(projected, key), Some(&value));
            }
        }
        let groups = [
            (
                "requested",
                &["runtime_key", "model", "effort", "task_class"][..],
            ),
            (
                "effective",
                &["model", "cli_id", "catalog_identity_reason", "effort"][..],
            ),
        ];
        assert!(groups.len() == 2);
        for (group, keys) in groups {
            let value = field(&body, group);
            assert!(value.is_some());
            let Some(value) = value else { return };
            assert!(keys.len() == 4);
            for key in keys {
                assert_eq!(field(value, key), Some(&expected), "{group}.{key}");
            }
        }
    }
}

#[test]
fn time_calendar_boundaries_and_floor() {
    use std::time::{Duration, UNIX_EPOCH};
    let cases = [
        (
            UNIX_EPOCH - Duration::from_secs(31_536_000),
            "1969-01-01T00:00:00.000Z",
        ),
        (UNIX_EPOCH, "1970-01-01T00:00:00.000Z"),
        (
            UNIX_EPOCH + Duration::from_secs(946_684_800),
            "2000-01-01T00:00:00.000Z",
        ),
        (
            UNIX_EPOCH + Duration::from_secs(2_145_916_800),
            "2038-01-01T00:00:00.000Z",
        ),
        (
            UNIX_EPOCH - Duration::from_nanos(100),
            "1969-12-31T23:59:59.999Z",
        ),
        (
            UNIX_EPOCH + Duration::from_nanos(1_999_900),
            "1970-01-01T00:00:00.001Z",
        ),
    ];
    assert!(cases.len() == 6);
    for (time, expected) in cases {
        assert_eq!(manual_wire::time(time).as_deref(), Some(expected));
    }
    assert_eq!(
        manual_wire::time(UNIX_EPOCH + Duration::from_nanos(100)).as_deref(),
        Some("1970-01-01T00:00:00.000Z")
    );
}

#[test]
fn gate_projection_variants() {
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_feature_ports::model_choice::{GateKind, GateOutcome};
    use wefton_foundation::core_error::JsonValue;
    let fixture = gate_fixture();
    assert!(fixture.is_some());
    let Some((base, _, _)) = fixture else { return };
    let kinds = [
        (GateKind::Authority, "authority"),
        (GateKind::BindingValidity, "binding_validity"),
        (GateKind::ModelValidity, "model_validity"),
        (GateKind::Sensitivity, "sensitivity"),
        (GateKind::Session, "session"),
        (GateKind::Quota, "quota"),
        (GateKind::Budget, "budget"),
        (GateKind::ReviewDiversity, "review_diversity"),
    ];
    let outcomes = [
        (GateOutcome::Pass, "pass"),
        (GateOutcome::Held, "held"),
        (GateOutcome::Refused, "refused"),
        (GateOutcome::Unknown, "unknown"),
        (GateOutcome::NotApplicable, "not_applicable"),
    ];
    assert!(kinds.len() == 8);
    for (kind, name) in kinds {
        assert!(outcomes.len() == 5);
        for (outcome, outcome_name) in &outcomes {
            let resets = [None, Some(UNIX_EPOCH)];
            assert!(resets.len() == 2);
            for reset in resets {
                let mut choice = base.clone();
                let Some(gate) = choice.gate_outcomes.first_mut() else {
                    return;
                };
                gate.gate = kind.clone();
                gate.outcome = outcome.clone();
                gate.reset_at = reset;
                let body = manual_wire::body(&choice);
                assert!(body.is_some());
                let Some(body) = body else { return };
                let gates = field(&body, "gate_outcomes");
                assert!(matches!(gates, Some(JsonValue::Array(_))));
                let Some(JsonValue::Array(gates)) = gates else {
                    return;
                };
                assert!(!gates.is_empty());
                let Some(projected) = gates.first() else {
                    return;
                };
                assert_eq!(
                    field(projected, "gate"),
                    Some(&JsonValue::String(name.into()))
                );
                assert_eq!(
                    field(projected, "outcome"),
                    Some(&JsonValue::String((*outcome_name).into()))
                );
                let expected = if reset.is_some() {
                    JsonValue::String("1970-01-01T00:00:00.000Z".into())
                } else {
                    JsonValue::Null
                };
                assert_eq!(field(projected, "reset_at"), Some(&expected));
            }
        }
    }
    let mut invalid = base;
    let Some(gate) = invalid.gate_outcomes.first_mut() else {
        return;
    };
    gate.reset_at = Some(UNIX_EPOCH + Duration::from_secs(253_402_300_800));
    assert!(manual_wire::body(&invalid).is_none());
}

#[test]
fn source_projection_variants_and_invalid_time() {
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_feature_ports::model_choice::SelectionSource;
    use wefton_foundation::core_error::JsonValue;
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((base, _, _)) = fixture else { return };
    let cases = [
        (SelectionSource::HumanDispatch, "human_dispatch"),
        (SelectionSource::HumanTask, "human_task"),
        (SelectionSource::LeaderExplicit, "leader_explicit"),
        (SelectionSource::Tuned, "tuned"),
        (SelectionSource::TaskMap, "task_map"),
        (SelectionSource::Legacy, "legacy"),
        (SelectionSource::RetainedF3, "retained_f3"),
        (SelectionSource::ProductRetained, "product_retained"),
        (SelectionSource::UntieredFallback, "untiered_fallback"),
    ];
    assert!(cases.len() == 9);
    for (source, expected) in cases {
        let mut choice = base.clone();
        choice.selection_source = source;
        let body = manual_wire::body(&choice);
        assert!(body.is_some());
        let Some(body) = body else { return };
        assert_eq!(
            field(&body, "selection_source"),
            Some(&JsonValue::String(expected.into()))
        );
    }
    let mut invalid = base;
    invalid.proposed_at = UNIX_EPOCH + Duration::from_secs(253_402_300_800);
    assert!(manual_wire::body(&invalid).is_none());
}

#[test]
fn task_and_tier_mappings() {
    use wefton_feature_ports::model_choice::{TaskType, Tier};
    use wefton_foundation::core_error::JsonValue;
    let tiers = [
        (Tier::Top, "top"),
        (Tier::Working, "working"),
        (Tier::Light, "light"),
        (Tier::High, "high"),
        (Tier::Mid, "mid"),
        (Tier::Low, "low"),
    ];
    assert!(tiers.len() == 6);
    for (tier, expected) in tiers {
        assert_eq!(
            manual_source::tier(Some(&tier)),
            JsonValue::String(expected.into())
        );
    }
    assert_eq!(manual_source::tier(None), JsonValue::Null);
    let tasks = [
        (TaskType::DesignDraft, "design_draft"),
        (TaskType::Review, "review"),
        (TaskType::Implementation, "implementation"),
        (TaskType::TestRun, "test_run"),
        (TaskType::CodeFix, "code_fix"),
        (TaskType::Build, "build"),
        (TaskType::MechanicalEdit, "mechanical_edit"),
    ];
    assert!(tasks.len() == 7);
    for (task, expected) in tasks {
        assert_eq!(
            manual_source::task(Some(&task)),
            JsonValue::String(expected.into())
        );
    }
    assert_eq!(manual_source::task(None), JsonValue::Null);
}

#[test]
fn candidate_effort_evidence_alternatives() {
    use wefton_feature_ports::model_choice::{
        RoutingCandidate, RoutingEffortEvidence, RoutingEffortSource, RoutingIdentity,
        routing_snapshot, validate_routing_snapshot,
    };
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, request)) = fixture else {
        return;
    };
    choice.effective.effort = Some("high".into());
    choice.choice_id = "pc_51438046b13903dd9efeca1cdbe56a4f05b926900799689d4d88b67f25c2444d".into();
    let cases = [
        (true, false, false, true),
        (false, true, false, true),
        (true, true, true, true),
        (true, true, false, false),
    ];
    assert!(cases.len() == 4);
    for (matching, evidence, allowed, expected) in cases {
        let mut snapshot = routing_snapshot(&request.routing_context).clone();
        snapshot.retained = choice.effective.clone();
        snapshot.candidates.push(RoutingCandidate {
            identity: RoutingIdentity {
                runtime_key: if matching { "runtime-a" } else { "other" }.into(),
                model: Some("model-a".into()),
            },
            listing_revision: None,
            available: None,
            channel: None,
            channel_revision: None,
            vendor: None,
            efforts: evidence.then(|| RoutingEffortEvidence {
                levels: vec![if allowed { "high" } else { "low" }.into()],
                source: RoutingEffortSource::Cli,
                observed_at: request.proposed_at,
                current: None,
                role_default: None,
            }),
            effort_required: false,
            tier_provenance: None,
            prices_complete: false,
            sample_only: false,
            rank: 0,
            research_task_id: None,
        });
        let context = validate_routing_snapshot(snapshot);
        assert!(context.is_ok());
        let Ok(context) = context else { return };
        let mut current = request.clone();
        current.routing_context = context;
        let result = wefton_model_rules::choice::validate_proposed_choice(
            &choice, &tiers, &current, None, None,
        );
        if expected {
            assert!(result.is_ok());
            assert!(matches!(result, Ok(())));
        } else {
            assert!(matches!(&result, Err(error)
            if error.code == wefton_foundation::core_error::ErrorCode::InvalidInput
            && error.message == "Effort not in model"
            && error.details == std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("effort_not_in_model".into()),
            )])));
            assert!(matches!(result, Err(error) if error.message == "Effort not in model"));
        }
    }
}

#[test]
fn effort_matches_both_runtime_and_model() {
    use wefton_feature_ports::model_choice::{
        RoutingCandidate, RoutingEffortEvidence, RoutingEffortSource, RoutingIdentity,
        routing_snapshot, validate_routing_snapshot,
    };
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, request)) = fixture else {
        return;
    };
    choice.effective.effort = Some("high".into());
    choice.choice_id = "pc_51438046b13903dd9efeca1cdbe56a4f05b926900799689d4d88b67f25c2444d".into();
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.retained = choice.effective.clone();
    let candidate = RoutingCandidate {
        identity: RoutingIdentity {
            runtime_key: "runtime-a".into(),
            model: Some("model-b".into()),
        },
        listing_revision: None,
        available: None,
        channel: None,
        channel_revision: None,
        vendor: None,
        efforts: Some(RoutingEffortEvidence {
            levels: vec!["low".into()],
            source: RoutingEffortSource::Cli,
            observed_at: request.proposed_at,
            current: None,
            role_default: None,
        }),
        effort_required: false,
        tier_provenance: None,
        prices_complete: false,
        sample_only: false,
        rank: 0,
        research_task_id: None,
    };
    let no_candidate = validate_routing_snapshot(snapshot.clone());
    assert!(no_candidate.is_ok());
    let Ok(no_candidate) = no_candidate else {
        return;
    };
    let mut current = request.clone();
    current.routing_context = no_candidate;
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &current, None, None),
        Ok(())
    ));
    snapshot.candidates.push(candidate.clone());
    let other_model = validate_routing_snapshot(snapshot.clone());
    assert!(other_model.is_ok());
    let Ok(other_model) = other_model else { return };
    current.routing_context = other_model;
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &current, None, None),
        Ok(())
    ));
    snapshot.candidates.clear();
    let mut matching = candidate;
    matching.identity.model = Some("model-a".into());
    snapshot.candidates.push(matching);
    let matching = validate_routing_snapshot(snapshot);
    assert!(matching.is_ok());
    let Ok(matching) = matching else { return };
    current.routing_context = matching;
    assert!(
        matches!(wefton_model_rules::choice::validate_proposed_choice(
        &choice, &tiers, &current, None, None), Err(error)
        if error.code == ErrorCode::InvalidInput && error.message == "Effort not in model"
        && error.details == std::collections::BTreeMap::from([(
            "reason".into(), JsonValue::String("effort_not_in_model".into())
        )]))
    );
}

#[test]
fn calendar_extremes_and_gate_time_failures() {
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    #[cfg(not(windows))]
    assert!(
        manual_wire::time(UNIX_EPOCH - Duration::from_secs(62_167_219_200)).as_deref()
            == Some("0000-01-01T00:00:00.000Z")
    );
    #[cfg(windows)]
    assert!(
        manual_wire::time(UNIX_EPOCH - Duration::from_secs(11_644_473_600)).as_deref()
            == Some("1601-01-01T00:00:00.000Z")
    );
    assert!(
        manual_wire::time(UNIX_EPOCH + Duration::from_secs(253_402_300_799)).as_deref()
            == Some("9999-12-31T23:59:59.000Z")
    );
    #[cfg(not(windows))]
    assert!(manual_wire::time(UNIX_EPOCH - Duration::from_secs(62_167_219_201)).is_none());
    #[cfg(windows)]
    assert!(manual_wire::time(UNIX_EPOCH + Duration::from_secs(253_402_300_800)).is_none());
    let fixture = gate_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request)) = fixture else {
        return;
    };
    let mut observed = base.clone();
    let Some(gate) = observed.gate_outcomes.first_mut() else {
        return;
    };
    gate.observed_at = UNIX_EPOCH + Duration::from_secs(253_402_300_800);
    assert!(manual_wire::body(&observed).is_none());
    assert!(
        matches!(wefton_model_rules::choice::validate_proposed_choice(
        &observed, &tiers, &request, None, None), Err(error)
        if error.code == ErrorCode::InvalidInput && error.message == "Invalid choice shape"
        && error.details.get("reason") == Some(&JsonValue::String("choice_shape_invalid".into())))
    );
    let mut until = base;
    let Some(gate) = until.gate_outcomes.first_mut() else {
        return;
    };
    gate.valid_until = UNIX_EPOCH + Duration::from_secs(253_402_300_800);
    assert!(manual_wire::body(&until).is_none());
    assert!(
        matches!(wefton_model_rules::choice::validate_proposed_choice(
        &until, &tiers, &request, None, None), Err(error)
        if error.code == ErrorCode::InvalidInput && error.message == "Invalid choice shape"
        && error.details.get("reason") == Some(&JsonValue::String("choice_shape_invalid".into())))
    );
}

#[test]
fn request_time_compares_projected_milliseconds() {
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((choice, tiers, mut request)) = fixture else {
        return;
    };
    request.proposed_at += std::time::Duration::from_nanos(999_900);
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    request.proposed_at += std::time::Duration::from_nanos(100);
    assert!(
        matches!(wefton_model_rules::choice::validate_proposed_choice(
        &choice, &tiers, &request, None, None), Err(error)
        if error.code == wefton_foundation::core_error::ErrorCode::InvalidInput
        && error.message == "Choice differs from request"
        && error.details.get("reason") == Some(&wefton_foundation::core_error::JsonValue::String(
            "choice_request_mismatch".into())))
    );
    request.proposed_at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(253_402_300_800);
    assert!(
        matches!(wefton_model_rules::choice::validate_proposed_choice(
        &choice, &tiers, &request, None, None), Err(error)
        if error.code == wefton_foundation::core_error::ErrorCode::InvalidInput
        && error.message == "Choice differs from request"
        && error.details == std::collections::BTreeMap::from([("reason".into(),
            wefton_foundation::core_error::JsonValue::String("choice_request_mismatch".into()))]))
    );
}

#[test]
fn tier_reason_cartesian_decision_five() {
    use wefton_feature_ports::model_choice::Tier;
    let tiers = [
        None,
        Some(Tier::Working),
        Some(Tier::Light),
        Some(Tier::Mid),
        Some(Tier::High),
        Some(Tier::Low),
        Some(Tier::Top),
    ];
    let blanks = [
        None,
        Some(""),
        Some(" \t\u{00a0}"),
        Some("\u{0009}"),
        Some("\u{000a}"),
        Some("\u{000b}"),
        Some("\u{000c}"),
        Some("\u{000d}"),
        Some("\u{0020}"),
        Some("\u{0085}"),
        Some("\u{00a0}"),
        Some("\u{1680}"),
        Some("\u{2000}"),
        Some("\u{2001}"),
        Some("\u{2002}"),
        Some("\u{2003}"),
        Some("\u{2004}"),
        Some("\u{2005}"),
        Some("\u{2006}"),
        Some("\u{2007}"),
        Some("\u{2008}"),
        Some("\u{2009}"),
        Some("\u{200a}"),
        Some("\u{2028}"),
        Some("\u{2029}"),
        Some("\u{202f}"),
        Some("\u{205f}"),
        Some("\u{3000}"),
    ];
    let nonblank = [
        Some("mechanical review"),
        Some("\u{200b}"),
        Some("\u{feff}"),
        Some(" \u{200b} "),
    ];
    assert!(tiers.len() == 7);
    for effective in &tiers {
        assert!(tiers.len() == 7);
        for recommendation in &tiers {
            assert!(blanks.len() == 28);
            for reason in blanks {
                let expected = recommendation.is_some() && effective != recommendation;
                assert!(
                    wefton_model_rules::choice::tier_reason_required(
                        effective.clone(),
                        recommendation.clone(),
                        reason,
                        true
                    ) == expected
                );
                assert!(!wefton_model_rules::choice::tier_reason_required(
                    effective.clone(),
                    recommendation.clone(),
                    reason,
                    false
                ));
            }
            assert!(nonblank.len() == 4);
            for reason in nonblank {
                assert!(!wefton_model_rules::choice::tier_reason_required(
                    effective.clone(),
                    recommendation.clone(),
                    reason,
                    true
                ));
                assert!(!wefton_model_rules::choice::tier_reason_required(
                    effective.clone(),
                    recommendation.clone(),
                    reason,
                    false
                ));
            }
        }
    }
}

fn rehash_choice(choice: &mut wefton_feature_ports::model_choice::ProposedChoice) -> bool {
    let Some(body) = manual_wire::body(choice) else {
        return false;
    };
    let Ok((_, digest)) = wefton_foundation::core_error::canonical_body_digest(&body) else {
        return false;
    };
    choice.choice_id = format!("pc_{digest}");
    true
}

#[test]
fn nested_identifier_and_reason_near_boundaries() {
    use wefton_feature_ports::model_choice::Gate;
    type Setter = fn(&mut Gate, String);
    let setters: [Setter; 10] = [
        |gate, value| gate.owner = value,
        |gate, value| gate.project_id = value,
        |gate, value| gate.actor = value,
        |gate, value| gate.runtime_key = value,
        |gate, value| gate.canonical_model_id = Some(value),
        |gate, value| gate.binding_id = value,
        |gate, value| gate.task_id = Some(value),
        |gate, value| gate.request_scope = value,
        |gate, value| gate.record_id = value,
        |gate, value| gate.evaluation_id = value,
    ];
    let fixture = gate_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request)) = fixture else {
        return;
    };
    assert!(setters.len() == 10);
    for set in setters {
        let mut choice = base.clone();
        let Some(gate) = choice.gate_outcomes.first_mut() else {
            return;
        };
        set(gate, "x".repeat(255));
        assert!(rehash_choice(&mut choice));
        assert!(matches!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &request, None, None
            ),
            Ok(())
        ));
    }
    let mut choice = base;
    let Some(gate) = choice.gate_outcomes.first_mut() else {
        return;
    };
    gate.reason = "x".repeat(2047);
    gate.task_id = None;
    gate.canonical_model_id = None;
    assert!(rehash_choice(&mut choice));
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
}

#[test]
fn identifier_control_character_boundaries() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let fixture = gate_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request)) = fixture else {
        return;
    };
    let cases = [
        ("\u{001f}", false),
        ("\u{0020}", true),
        ("\u{007e}", true),
        ("\u{007f}", false),
        ("\u{009f}", false),
        ("\u{00a0}", true),
    ];
    assert!(cases.len() == 6);
    for (value, accepted) in cases {
        let mut choice = base.clone();
        let Some(gate) = choice.gate_outcomes.first_mut() else {
            return;
        };
        gate.owner = value.into();
        assert!(rehash_choice(&mut choice));
        let result = wefton_model_rules::choice::validate_proposed_choice(
            &choice, &tiers, &request, None, None,
        );
        if accepted {
            assert!(matches!(result, Ok(())));
        } else {
            assert!(matches!(result, Err(error)
                if error.code == ErrorCode::InvalidInput
                && error.message == "Invalid choice limits"
                && error.details.get("reason") == Some(&JsonValue::String("choice_limits_invalid".into()))));
        }
    }
}

#[test]
fn canonical_safe_revision_boundaries() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let fixture = gate_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, request)) = fixture else {
        return;
    };
    choice.policy_revision = 9_007_199_254_740_991;
    assert!(rehash_choice(&mut choice));
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    choice.policy_revision += 1;
    assert!(
        matches!(wefton_model_rules::choice::validate_proposed_choice(
        &choice, &tiers, &request, None, None), Err(error)
        if error.code == ErrorCode::InvalidInput && error.message == "Invalid choice shape"
        && error.details.get("reason") == Some(&JsonValue::String("choice_shape_invalid".into())))
    );
    choice.policy_revision = 0;
    let Some(gate) = choice.gate_outcomes.first_mut() else {
        return;
    };
    gate.revision = 9_007_199_254_740_991;
    assert!(rehash_choice(&mut choice));
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let Some(gate) = choice.gate_outcomes.first_mut() else {
        return;
    };
    gate.revision += 1;
    assert!(
        matches!(wefton_model_rules::choice::validate_proposed_choice(
        &choice, &tiers, &request, None, None), Err(error)
        if error.code == ErrorCode::InvalidInput && error.message == "Invalid choice shape"
        && error.details.get("reason") == Some(&JsonValue::String("choice_shape_invalid".into())))
    );
    choice.policy_revision = 9_007_199_254_740_990;
    let Some(gate) = choice.gate_outcomes.first_mut() else {
        return;
    };
    gate.revision = 9_007_199_254_740_990;
    assert!(rehash_choice(&mut choice));
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
}

#[test]
fn shape_guards_use_rehashed_mutants() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request)) = fixture else {
        return;
    };
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&base, &tiers, &request, None, None),
        Ok(())
    ));
    let changes: [fn(&mut wefton_feature_ports::model_choice::ProposedChoice); 3] = [
        |choice| choice.version = 2,
        |choice| choice.run_id = Some("run-a".into()),
        |choice| choice.map_version = 0,
    ];
    assert!(changes.len() == 3);
    for change in changes {
        let mut choice = base.clone();
        change(&mut choice);
        assert!(rehash_choice(&mut choice));
        assert!(
            matches!(wefton_model_rules::choice::validate_proposed_choice(
            &choice, &tiers, &request, None, None), Err(error)
            if error.code == ErrorCode::InvalidInput && error.message == "Invalid choice shape"
            && error.details.get("reason") == Some(&JsonValue::String("choice_shape_invalid".into())))
        );
    }
    let mut choice = base;
    choice.map_version = 2;
    assert!(rehash_choice(&mut choice));
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
}

#[test]
fn request_project_mismatch_with_valid_choice_id() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((choice, tiers, mut request)) = fixture else {
        return;
    };
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    request.project_id = "other-project".into();
    assert!(
        matches!(wefton_model_rules::choice::validate_proposed_choice(
        &choice, &tiers, &request, None, None), Err(error)
        if error.code == ErrorCode::InvalidInput && error.message == "Choice differs from request"
        && error.details.get("reason") == Some(&JsonValue::String("choice_request_mismatch".into())))
    );
}

#[test]
fn remaining_optional_projection_boundaries() {
    use wefton_feature_ports::model_choice::Tier;
    use wefton_foundation::core_error::JsonValue;
    let fixture = gate_fixture();
    assert!(fixture.is_some());
    let Some((base, _, _)) = fixture else { return };
    let cases = [false, true];
    assert!(cases.len() == 2);
    for present in cases {
        let mut choice = base.clone();
        let option = present.then(|| "value".to_string());
        choice.task_id = option.clone();
        choice.run_id = option.clone();
        choice.classification_reason = option.clone();
        choice.tier_reason = option.clone();
        choice.override_ref = option.clone();
        choice.recommended_tier = present.then_some(Tier::Top);
        let Some(gate) = choice.gate_outcomes.first_mut() else {
            return;
        };
        gate.canonical_model_id = option.clone();
        gate.task_id = option;
        let body = manual_wire::body(&choice);
        assert!(body.is_some());
        let Some(body) = body else { return };
        let expected = if present {
            JsonValue::String("value".into())
        } else {
            JsonValue::Null
        };
        let keys = [
            "task_id",
            "run_id",
            "classification_reason",
            "tier_reason",
            "override_ref",
        ];
        assert!(keys.len() == 5);
        for key in keys {
            assert!(field(&body, key) == Some(&expected), "root {key}");
        }
        let tier = if present {
            JsonValue::String("top".into())
        } else {
            JsonValue::Null
        };
        assert!(field(&body, "recommended_tier") == Some(&tier));
        let Some(JsonValue::Array(gates)) = field(&body, "gate_outcomes") else {
            return;
        };
        assert!(gates.len() == 1);
        let Some(gate) = gates.first() else { return };
        assert!(field(gate, "canonical_model_id") == Some(&expected));
        assert!(field(gate, "task_id") == Some(&expected));
    }
}

#[test]
fn tier_reason_exclusion_neighbors() {
    use wefton_feature_ports::model_choice::Tier;
    let neighbors = [
        '\u{0008}', '\u{000e}', '\u{001f}', '\u{0021}', '\u{0084}', '\u{0086}', '\u{009f}',
        '\u{00a1}', '\u{167f}', '\u{1681}', '\u{1fff}', '\u{200b}', '\u{2027}', '\u{202a}',
        '\u{202e}', '\u{2030}', '\u{205e}', '\u{2060}', '\u{2fff}', '\u{3001}', '\u{feff}',
    ];
    assert!(neighbors.len() == 21);
    for neighbor in neighbors {
        let reason = neighbor.to_string();
        assert!(!wefton_model_rules::choice::tier_reason_required(
            Some(Tier::Working),
            Some(Tier::Top),
            Some(&reason),
            true
        ));
    }
}
