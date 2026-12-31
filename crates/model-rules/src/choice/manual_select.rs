use super::manual_wire::body;
use wefton_feature_ports::model_choice::*;
use wefton_foundation::core_error::{WeftonError, canonical_body_digest};

fn kind_name(kind: &GateKind) -> &'static str {
    match kind {
        GateKind::Authority => "authority",
        GateKind::BindingValidity => "binding_validity",
        GateKind::ModelValidity => "model_validity",
        GateKind::Sensitivity => "sensitivity",
        GateKind::Session => "session",
        GateKind::Quota => "quota",
        GateKind::Budget => "budget",
        GateKind::ReviewDiversity => "review_diversity",
    }
}

fn candidates(
    request: &ChoiceRequest,
    tiers: &TierProjection,
    gates: &[Gate],
) -> Vec<ChoiceCandidate> {
    let snapshot = routing_snapshot(&request.routing_context);
    let mut result: Vec<_> = snapshot
        .candidates
        .iter()
        .map(|candidate| {
            let expectations: Vec<_> = snapshot
                .gate_expectations
                .iter()
                .filter(|e| e.identity == candidate.identity)
                .collect();
            let mut current = Vec::new();
            let mut missing = Vec::new();
            for e in &expectations {
                let gate = gates
                    .iter()
                    .filter(|g| {
                        g.gate == e.gate
                            && g.owner == e.owner
                            && g.revision == e.revision
                            && g.runtime_key == e.identity.runtime_key
                            && g.canonical_model_id == e.identity.model
                            && g.binding_id == e.binding_id
                            && g.request_scope == e.request_scope
                            && g.project_id == request.project_id
                            && g.actor == request.actor
                            && g.task_id == request.task_id
                            && g.evaluation_id == request.evaluation_id
                            && g.observed_at <= request.proposed_at
                            && request.proposed_at < g.valid_until
                    })
                    .min_by(|a, b| {
                        let rank = |outcome: &GateOutcome| match outcome {
                            GateOutcome::Held => 0,
                            GateOutcome::Refused => 1,
                            GateOutcome::Unknown => 2,
                            GateOutcome::Pass | GateOutcome::NotApplicable => 3,
                        };
                        (rank(&a.outcome), &a.record_id).cmp(&(rank(&b.outcome), &b.record_id))
                    });
                if let Some(gate) = gate {
                    current.push(gate.clone());
                } else {
                    missing.push(e.gate.clone());
                }
            }
            current.sort_by(|a, b| {
                (kind_name(&a.gate), &a.owner, &a.record_id).cmp(&(
                    kind_name(&b.gate),
                    &b.owner,
                    &b.record_id,
                ))
            });
            missing.sort_by_key(kind_name);
            let status = if current
                .iter()
                .any(|g| matches!(g.outcome, GateOutcome::Held | GateOutcome::Refused))
            {
                ChoiceCandidateStatus::Unavailable
            } else if expectations.is_empty()
                || !missing.is_empty()
                || current
                    .iter()
                    .any(|g| matches!(g.outcome, GateOutcome::Unknown))
            {
                ChoiceCandidateStatus::Unknown
            } else {
                ChoiceCandidateStatus::Eligible
            };
            let tier = tiers
                .rows
                .iter()
                .find(|r| {
                    r.runtime_key == candidate.identity.runtime_key
                        && Some(&r.canonical_model_id) == candidate.identity.model.as_ref()
                })
                .and_then(|r| r.effective_tier.clone());
            ChoiceCandidate {
                identity: candidate.identity.clone(),
                tier,
                status,
                gates: current,
                missing_gates: missing,
            }
        })
        .collect();
    result.sort_by(|a, b| {
        (&a.identity.runtime_key, &a.identity.model)
            .cmp(&(&b.identity.runtime_key, &b.identity.model))
    });
    result
}

fn recommendation(requested: &RequestedChoice, map: &TaskTierMap) -> Option<Tier> {
    let entries = &map.entries;
    requested.tier.clone().or_else(|| {
        requested.task_type.as_ref().map(|t| match t {
            TaskType::DesignDraft => entries.design_draft.clone(),
            TaskType::Review => entries.review.clone(),
            TaskType::Implementation => entries.implementation.clone(),
            TaskType::TestRun => entries.test_run.clone(),
            TaskType::CodeFix => entries.code_fix.clone(),
            TaskType::Build => entries.build.clone(),
            TaskType::MechanicalEdit => entries.mechanical_edit.clone(),
        })
    })
}

pub(super) fn select(
    request: &ChoiceRequest,
    tiers: &TierProjection,
    _capability: &[wefton_contracts::usage_records::RuntimeCapabilityRecord],
    gates: &[Gate],
    task_override: Option<&TaskModelOverride>,
    tuned: Option<&wefton_feature_ports::model_tuning::TuningDecision>,
) -> Result<ChoiceSelection, WeftonError> {
    let snapshot = routing_snapshot(&request.routing_context);
    if snapshot.routing_auto || task_override.is_some() || tuned.is_some() {
        return Err(super::super::model_policy::policy_error(
            "choice_source_invalid",
            "Unsupported selection path",
        ));
    }
    let candidates = candidates(request, tiers, gates);
    let recommended = recommendation(&request.requested, &snapshot.task_map);
    let mismatch = recommended.is_some() && recommended != snapshot.retained.tier;
    let blank = super::tier_reason_required(
        snapshot.retained.tier.clone(),
        recommended.clone(),
        request.tier_reason.as_deref(),
        true,
    );
    let mut reason = request.tier_reason.clone();
    let mut warnings = Vec::new();
    let source = match snapshot.origin {
        ChoiceOrigin::Review => {
            reason = Some("retained_review_choice".into());
            SelectionSource::ProductRetained
        }
        ChoiceOrigin::Queued => {
            reason = Some("retained_queued_choice".into());
            SelectionSource::ProductRetained
        }
        ChoiceOrigin::F3 => {
            reason = Some("retained_f3".into());
            SelectionSource::RetainedF3
        }
        ChoiceOrigin::Explicit if !snapshot.human_dimensions.is_empty() => {
            SelectionSource::HumanDispatch
        }
        ChoiceOrigin::Explicit if request.requested.task_type.is_none() => SelectionSource::Legacy,
        ChoiceOrigin::Explicit if request.requested.model.is_some() || (mismatch && !blank) => {
            if blank && !request.requested.require_tier {
                warnings.push(ChoiceWarning {
                    code: ChoiceWarningCode::TierReasonRequired,
                    detail: Some(ChoiceWarningDetail::ReasonMissing),
                });
            }
            SelectionSource::LeaderExplicit
        }
        ChoiceOrigin::Explicit
            if mismatch
                && !tiers.rows.iter().any(|r| {
                    r.runtime_key == snapshot.retained.runtime_key
                        && r.effective_tier == recommended
                }) =>
        {
            reason = Some("classification_unavailable".into());
            SelectionSource::UntieredFallback
        }
        ChoiceOrigin::Explicit => {
            if blank && !request.requested.require_tier {
                warnings.push(ChoiceWarning {
                    code: ChoiceWarningCode::TaskTierMismatch,
                    detail: None,
                });
            }
            SelectionSource::TaskMap
        }
    };
    let mut refs = Vec::new();
    if snapshot.retained.tier.is_none() {
        refs.push("no_tier_evidence".to_string());
    }
    if let Some(reference) = &snapshot.retained_request_ref {
        refs.push(reference.clone());
    }
    refs.sort();
    refs.dedup();
    let selected_gates = candidates
        .iter()
        .find(|c| {
            c.identity.runtime_key == snapshot.retained.runtime_key
                && c.identity.model == snapshot.retained.model
        })
        .map_or_else(Vec::new, |c| c.gates.clone());
    let mut choice = ProposedChoice {
        version: 1,
        choice_id: String::new(),
        stage: ProposedStage::Proposed,
        project_id: request.project_id.clone(),
        task_id: request.task_id.clone(),
        run_id: None,
        requested: request.requested.clone(),
        effective: snapshot.retained.clone(),
        recommended_tier: recommended,
        classification_reason: request.classification_reason.clone(),
        tier_reason: reason,
        selection_source: source,
        override_ref: None,
        actor: request.actor.clone(),
        policy_revision: tiers.policy_revision,
        map_version: snapshot.task_map.version,
        registry_revision: tiers.registry_revision.clone(),
        evidence_refs: refs,
        gate_outcomes: selected_gates,
        proposed_at: request.proposed_at,
    };
    let shape =
        || super::super::model_policy::policy_error("choice_shape_invalid", "Invalid choice shape");
    let (_, digest) =
        canonical_body_digest(&body(&choice).ok_or_else(shape)?).map_err(|_| shape())?;
    choice.choice_id = format!("pc_{digest}");
    if request.requested.require_tier
        && matches!(choice.selection_source, SelectionSource::UntieredFallback)
    {
        let mut preliminary = choice.clone();
        preliminary.selection_source = SelectionSource::TaskMap;
        preliminary.tier_reason = request.tier_reason.clone();
        let (_, digest) =
            canonical_body_digest(&body(&preliminary).ok_or_else(shape)?).map_err(|_| shape())?;
        preliminary.choice_id = format!("pc_{digest}");
        super::validate_proposed_choice(&preliminary, tiers, request, task_override, tuned)?;
    }
    super::validate_proposed_choice(&choice, tiers, request, task_override, tuned)?;
    Ok(ChoiceSelection {
        outcome: ChoiceOutcome::Selected(Box::new(choice)),
        warnings,
        candidates,
        notices: Vec::new(),
    })
}
