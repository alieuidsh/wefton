use wefton_feature_ports::model_choice::Tier;

pub(super) fn tier_reason_required(
    effective: Option<Tier>,
    recommended: Option<Tier>,
    reason: Option<&str>,
    require_tier: bool,
) -> bool {
    require_tier
        && recommended.is_some()
        && effective != recommended
        && reason.is_none_or(|text| {
            text.chars().all(|c| {
                matches!(
                    c,
                    '\u{0009}'..='\u{000d}'
                        | '\u{0020}'
                        | '\u{0085}'
                        | '\u{00a0}'
                        | '\u{1680}'
                        | '\u{2000}'..='\u{200a}'
                        | '\u{2028}'
                        | '\u{2029}'
                        | '\u{202f}'
                        | '\u{205f}'
                        | '\u{3000}'
                )
            })
        })
}

pub(super) fn validate(
    choice: &wefton_feature_ports::model_choice::ProposedChoice,
    tiers: &wefton_feature_ports::model_choice::TierProjection,
    request: &wefton_feature_ports::model_choice::ChoiceRequest,
    task_override: Option<&wefton_feature_ports::model_choice::TaskModelOverride>,
    tuned: Option<&wefton_feature_ports::model_tuning::TuningDecision>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::model_choice::{ChoiceOrigin, SelectionSource, routing_snapshot};
    use wefton_foundation::core_error::canonical_body_digest;

    let snapshot = routing_snapshot(&request.routing_context);
    if let Some(scope) = &snapshot.automatic
        && (scope.project_id != request.project_id || scope.agent_id != request.agent_id)
    {
        return Err(super::super::model_policy::policy_error(
            "routing_snapshot_invalid",
            "Invalid routing snapshot",
        ));
    }
    if snapshot
        .retained_request_ref
        .as_ref()
        .is_some_and(|reference| {
            choice
                .evidence_refs
                .iter()
                .filter(|value| *value == reference)
                .count()
                != 1
        })
    {
        return Err(super::super::model_policy::policy_error(
            "routing_snapshot_invalid",
            "Invalid routing snapshot",
        ));
    }
    let body = super::manual_wire::body(choice).ok_or_else(|| {
        super::super::model_policy::policy_error("choice_shape_invalid", "Invalid choice shape")
    })?;
    if choice.version != 1 || choice.run_id.is_some() || choice.map_version == 0 {
        return Err(super::super::model_policy::policy_error(
            "choice_shape_invalid",
            "Invalid choice shape",
        ));
    }
    let (_, digest) = canonical_body_digest(&body).map_err(|_| {
        super::super::model_policy::policy_error("choice_shape_invalid", "Invalid choice shape")
    })?;
    let invalid_id = |value: &str| {
        value.is_empty()
            || value.len() > 256
            || value
                .chars()
                .any(|c| c <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&c))
    };
    if invalid_id(&choice.project_id)
        || invalid_id(&choice.actor)
        || invalid_id(&choice.registry_revision)
        || choice.task_id.as_deref().is_some_and(invalid_id)
        || choice.override_ref.as_deref().is_some_and(invalid_id)
        || choice.gate_outcomes.iter().any(|gate| {
            invalid_id(&gate.owner)
                || invalid_id(&gate.project_id)
                || invalid_id(&gate.actor)
                || invalid_id(&gate.runtime_key)
                || gate.canonical_model_id.as_deref().is_some_and(invalid_id)
                || invalid_id(&gate.binding_id)
                || invalid_id(&gate.request_scope)
                || invalid_id(&gate.record_id)
                || invalid_id(&gate.evaluation_id)
                || gate.task_id.as_deref().is_some_and(invalid_id)
                || gate.reason.len() > 2048
        })
        || choice.evidence_refs.len() > 1000
        || choice.evidence_refs.iter().any(|value| invalid_id(value))
        || choice
            .classification_reason
            .as_ref()
            .is_some_and(|value| value.len() > 2048)
        || choice
            .tier_reason
            .as_ref()
            .is_some_and(|value| value.len() > 2048)
    {
        return Err(super::super::model_policy::policy_error(
            "choice_limits_invalid",
            "Invalid choice limits",
        ));
    }
    if choice.project_id != request.project_id
        || choice.actor != request.actor
        || choice.task_id != request.task_id
        || choice.requested != request.requested
        || choice.classification_reason != request.classification_reason
        || super::manual_wire::time(choice.proposed_at)
            != super::manual_wire::time(request.proposed_at)
        || (choice.tier_reason != request.tier_reason
            && !match choice.tier_reason.as_deref() {
                Some("classification_unavailable") => {
                    choice.selection_source == SelectionSource::UntieredFallback
                }
                Some("retained_review_choice") => {
                    choice.selection_source == SelectionSource::ProductRetained
                        && snapshot.origin == ChoiceOrigin::Review
                }
                Some("retained_queued_choice") => {
                    choice.selection_source == SelectionSource::ProductRetained
                        && snapshot.origin == ChoiceOrigin::Queued
                }
                Some("retained_f3") => {
                    choice.selection_source == SelectionSource::RetainedF3
                        && snapshot.origin == ChoiceOrigin::F3
                }
                Some(reason) => tuned.is_some_and(|decision| {
                    choice.selection_source == SelectionSource::Tuned
                        && reason.strip_prefix("tuned:") == Some(decision.decision_id.as_str())
                }),
                None => false,
            })
    {
        return Err(super::super::model_policy::policy_error(
            "choice_request_mismatch",
            "Choice differs from request",
        ));
    }
    if choice.requested.require_tier && choice.requested.task_type.is_none() {
        return Err(super::super::model_policy::policy_error(
            "task_type_invalid",
            "Invalid task type",
        ));
    }
    if choice
        .requested
        .task_class
        .as_deref()
        .is_some_and(|s| !matches!(s, "A" | "B" | "C" | "D"))
    {
        let mut error =
            super::super::model_policy::policy_error("task_class_invalid", "Invalid task class");
        error.details.insert(
            "key".into(),
            wefton_foundation::core_error::JsonValue::String("task_class".into()),
        );
        return Err(error);
    }
    if choice.requested.task_class.is_some()
        && snapshot.task_class.is_some()
        && choice.requested.task_class != snapshot.task_class
    {
        let mut error = super::super::model_policy::policy_error(
            "task_class_conflict",
            "Conflicting task class",
        );
        error.details.insert(
            "key".into(),
            wefton_foundation::core_error::JsonValue::String("task_class".into()),
        );
        return Err(error);
    }
    let matching_row = tiers.rows.iter().find(|row| {
        row.runtime_key == choice.effective.runtime_key
            && choice.effective.model.as_deref() == Some(row.canonical_model_id.as_str())
    });
    if matching_row.is_some_and(|row| {
        choice.effective.cli_id.as_deref() != Some(row.cli_id.as_str())
            || choice.effective.tier != row.effective_tier
    }) || (matching_row.is_none() && choice.effective != snapshot.retained)
    {
        return Err(super::super::model_policy::policy_error(
            "choice_identity_invalid",
            "Invalid choice identity",
        ));
    }
    if (choice.selection_source == SelectionSource::HumanDispatch
        && snapshot.human_dimensions.is_empty())
        || (choice.selection_source == SelectionSource::RetainedF3
            && snapshot.origin != ChoiceOrigin::F3)
        || (choice.selection_source == SelectionSource::ProductRetained
            && !matches!(snapshot.origin, ChoiceOrigin::Review | ChoiceOrigin::Queued))
        || (choice.selection_source == SelectionSource::HumanTask
            && (choice.override_ref.is_none() || task_override.is_none()))
        || (choice.selection_source == SelectionSource::Tuned
            && tuned.is_none_or(|decision| {
                decision.chosen.as_ref().is_none_or(|chosen| {
                    chosen.runtime_key != choice.effective.runtime_key
                        || Some(chosen.model.as_str()) != choice.effective.model.as_deref()
                        || chosen.effort != choice.effective.effort
                }) || !choice.evidence_refs.contains(&decision.decision_id)
                    || (decision.kind == wefton_feature_ports::model_tuning::DecisionKind::Pinned
                        && snapshot.tuning_pin_event_id.as_ref().is_none_or(|pin| {
                            pin == &decision.decision_id || !choice.evidence_refs.contains(pin)
                        }))
            }))
        || (choice.selection_source == SelectionSource::UntieredFallback
            && choice.tier_reason.as_deref() != Some("classification_unavailable"))
    {
        return Err(super::super::model_policy::policy_error(
            "choice_source_invalid",
            "Invalid choice source",
        ));
    }
    if choice.selection_source == SelectionSource::HumanTask
        && task_override.is_some_and(|binding| {
            choice.override_ref.as_deref() != Some(binding.id.as_str())
                || binding.project_id != request.project_id
                || Some(binding.task_id.as_str()) != request.task_id.as_deref()
                || binding
                    .runtime_key
                    .as_deref()
                    .is_some_and(|runtime| runtime != choice.effective.runtime_key)
        })
    {
        return Err(super::super::model_policy::policy_error(
            "human_override_conflict",
            "Human override conflict",
        ));
    }
    if let Some(effort) = &choice.effective.effort
        && let Some(evidence) = snapshot
            .candidates
            .iter()
            .find(|candidate| {
                candidate.identity.runtime_key == choice.effective.runtime_key
                    && candidate.identity.model == choice.effective.model
            })
            .and_then(|candidate| candidate.efforts.as_ref())
        && !evidence.levels.contains(effort)
    {
        return Err(super::super::model_policy::policy_error(
            "effort_not_in_model",
            "Effort not in model",
        ));
    }
    if !matches!(
        choice.selection_source,
        SelectionSource::HumanDispatch
            | SelectionSource::HumanTask
            | SelectionSource::RetainedF3
            | SelectionSource::Tuned
    ) && tier_reason_required(
        choice.effective.tier.clone(),
        choice.recommended_tier.clone(),
        choice.tier_reason.as_deref(),
        choice.requested.require_tier,
    ) {
        let (reason, message) = if choice.requested.model.is_some() {
            ("tier_reason_required", "Tier reason required")
        } else {
            ("task_tier_mismatch", "Task tier mismatch")
        };
        return Err(super::super::model_policy::policy_error(reason, message));
    }
    if choice.choice_id != format!("pc_{digest}") {
        return Err(super::super::model_policy::policy_error(
            "choice_id_invalid",
            "Invalid choice id",
        ));
    }
    Ok(())
}
