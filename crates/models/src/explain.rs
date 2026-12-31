#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TiersScope {
    GlobalTiersProjectAuthorization,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainCoverage {
    pub included: u64,
    pub total: u64,
    pub complete: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingProjectionRow {
    pub runtime_key: String,
    pub canonical_model_id: String,
    pub bound: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TiersView {
    pub version: u32,
    pub project_id: String,
    pub scope: crate::explain::TiersScope,
    pub project_binding_ids: Vec<String>,
    pub binding_projection: Vec<crate::explain::BindingProjectionRow>,
    pub tiers: wefton_feature_ports::model_choice::TierProjection,
    pub task_tier_map: wefton_feature_ports::model_choice::TaskTierMap,
    pub coverage: crate::explain::ExplainCoverage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedChoice {
    Admitted(Box<wefton_feature_ports::model_choice::AdmittedChoice>),
    HeldProposal(Box<wefton_feature_ports::model_choice::ProposedChoice>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRef {
    pub id: String,
    pub revision: u64,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRef {
    pub id: String,
    pub evaluated_at: std::time::SystemTime,
    pub verdict: wefton_feature_ports::batch_check::BatchVerdict,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoneyProjection {
    MoneyResult(wefton_feature_ports::batch_check::MoneyResult),
    Reason(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaProjection {
    pub rows: Vec<wefton_feature_ports::batch_check::WindowCheck>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestRef {
    pub id: Option<String>,
    pub observed_at: Option<std::time::SystemTime>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacingRef {
    pub ids: Vec<String>,
    pub observed_at: Option<std::time::SystemTime>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlternativeStatus {
    Eligible,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alternative {
    pub runtime_key: String,
    pub model: String,
    pub tier: Option<wefton_feature_ports::model_choice::Tier>,
    pub status: crate::explain::AlternativeStatus,
    pub gate_refs: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explanation {
    pub choice_id: String,
    pub requested: wefton_feature_ports::model_choice::RequestedChoice,
    pub effective: wefton_feature_ports::model_choice::EffectiveChoice,
    pub recommended_tier: Option<wefton_feature_ports::model_choice::Tier>,
    pub why: String,
    pub precedence: wefton_feature_ports::model_choice::SelectionSource,
    pub override_ref: Option<String>,
    pub policy_revision: u64,
    pub evidence_refs: Vec<String>,
    pub plan_ref: Option<crate::explain::PlanRef>,
    pub check_ref: Option<crate::explain::CheckRef>,
    pub money: crate::explain::MoneyProjection,
    pub quota: crate::explain::QuotaProjection,
    pub digest: crate::explain::DigestRef,
    pub pacing: crate::explain::PacingRef,
    pub alternatives: Vec<crate::explain::Alternative>,
    pub next_action: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceView {
    pub version: u32,
    pub project_id: String,
    pub selector: wefton_feature_ports::model_choice::ChoiceSelector,
    pub choices: Vec<wefton_feature_ports::model_choice::AdmittedChoice>,
    pub held_proposals: Vec<wefton_feature_ports::model_choice::ProposedChoice>,
    pub explanations: Vec<crate::explain::Explanation>,
    pub coverage: crate::explain::ExplainCoverage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplainRefusal {
    InvalidChoiceSelector,
    ChoiceNotFound,
    ModelsActorRefused,
}

fn deferred_refusal(reason: &str) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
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

fn source_story(source: &wefton_feature_ports::model_choice::SelectionSource) -> &'static str {
    use wefton_feature_ports::model_choice::SelectionSource;
    match source {
        SelectionSource::HumanDispatch => "a human dispatcher chose this model explicitly",
        SelectionSource::HumanTask => "a human chose this model for the task",
        SelectionSource::LeaderExplicit => "the leader chose this model explicitly",
        SelectionSource::Tuned => "a tuning decision chose this model",
        SelectionSource::TaskMap => "the task-tier map chose this model",
        SelectionSource::Legacy => "a retained explicit spawn choice",
        SelectionSource::RetainedF3 => "a retained F3 choice",
        SelectionSource::ProductRetained => "a retained product choice",
        SelectionSource::UntieredFallback => "untiered fallback without tier evidence",
        SelectionSource::Reconstructed => "the choice was not recorded at spawn",
        SelectionSource::SpawnRecorded => "the choice recorded at spawn",
    }
}

fn tier_from_name(name: &str) -> Option<wefton_feature_ports::model_choice::Tier> {
    use wefton_feature_ports::model_choice::Tier;
    match name {
        "top" => Some(Tier::Top),
        "working" => Some(Tier::Working),
        "light" => Some(Tier::Light),
        "high" => Some(Tier::High),
        "mid" => Some(Tier::Mid),
        "low" => Some(Tier::Low),
        _ => None,
    }
}

fn source_story_zh(source: &wefton_feature_ports::model_choice::SelectionSource) -> &'static str {
    use wefton_feature_ports::model_choice::SelectionSource;
    match source {
        SelectionSource::HumanDispatch => "人工調度員明確選擇此模型",
        SelectionSource::HumanTask => "人類為此任務選擇此模型",
        SelectionSource::LeaderExplicit => "領導者明確選擇此模型",
        SelectionSource::Tuned => "調校決策選擇此模型",
        SelectionSource::TaskMap => "任務層級對應選擇此模型",
        SelectionSource::Legacy => "保留的明確產生選擇",
        SelectionSource::RetainedF3 => "保留的 F3 選擇",
        SelectionSource::ProductRetained => "保留的產品選擇",
        SelectionSource::UntieredFallback => "無層級證據的備援選擇",
        SelectionSource::Reconstructed => "模型選擇未在產生時記錄",
        SelectionSource::SpawnRecorded => "產生時記錄的選擇",
    }
}

fn verdict_name(verdict: &wefton_feature_ports::batch_check::BatchVerdict) -> &'static str {
    use wefton_feature_ports::batch_check::BatchVerdict;
    match verdict {
        BatchVerdict::Enough => "enough",
        BatchVerdict::Risk => "risk",
        BatchVerdict::Unknown => "unknown",
    }
}

fn pacing_id_of(candidate: &wefton_contracts::usage_outcome_records::PacingCandidate) -> String {
    use wefton_contracts::usage_outcome_records::UsageNoticeKey;
    match &candidate.key {
        UsageNoticeKey::ReadHealth {
            failure_episode_id, ..
        } => failure_episode_id.clone(),
        UsageNoticeKey::Pacing {
            quota_episode_id, ..
        } => quota_episode_id.clone(),
        UsageNoticeKey::Digest { digest_id, .. } => digest_id.clone(),
        UsageNoticeKey::Legacy { identity }
        | UsageNoticeKey::Composite { identity }
        | UsageNoticeKey::Routing { identity, .. } => identity.clone(),
    }
}

fn explain_why_en(
    source: &wefton_feature_ports::model_choice::SelectionSource,
    requested: &wefton_feature_ports::model_choice::RequestedChoice,
    effective: &wefton_feature_ports::model_choice::EffectiveChoice,
    recommended_tier: Option<&wefton_feature_ports::model_choice::Tier>,
    classification_reason: Option<&str>,
    tier_reason: Option<&str>,
) -> String {
    let mut why = String::from(source_story(source));
    why.push_str("; effective choice is ");
    why.push_str(&effective.runtime_key);
    if let Some(model) = effective.model.as_deref() {
        why.push('/');
        why.push_str(model);
    }
    if let Some(effort) = effective.effort.as_deref() {
        why.push_str(" at effort ");
        why.push_str(effort);
    }
    match recommended_tier {
        Some(tier) => {
            why.push_str("; recommended tier ");
            why.push_str(tier_name(tier));
        }
        None => why.push_str("; no tier recommendation"),
    }
    if requested.model.as_deref() != effective.model.as_deref()
        && let Some(model) = requested.model.as_deref()
    {
        why.push_str("; requested model ");
        why.push_str(model);
        why.push_str(" was replaced");
    }
    if let Some(reason) = classification_reason {
        why.push_str("; ");
        why.push_str(reason);
    }
    if let Some(reason) = tier_reason {
        why.push_str("; ");
        why.push_str(reason);
    }
    why
}

fn explain_why_zh(
    source: &wefton_feature_ports::model_choice::SelectionSource,
    requested: &wefton_feature_ports::model_choice::RequestedChoice,
    effective: &wefton_feature_ports::model_choice::EffectiveChoice,
    recommended_tier: Option<&wefton_feature_ports::model_choice::Tier>,
    classification_reason: Option<&str>,
    tier_reason: Option<&str>,
) -> String {
    let mut why = String::from(source_story_zh(source));
    why.push_str("；有效選擇是 ");
    why.push_str(&effective.runtime_key);
    if let Some(model) = effective.model.as_deref() {
        why.push('/');
        why.push_str(model);
    }
    if let Some(effort) = effective.effort.as_deref() {
        why.push_str("，努力程度 ");
        why.push_str(effort);
    }
    match recommended_tier {
        Some(tier) => {
            why.push_str("；建議層級 ");
            why.push_str(tier_name(tier));
        }
        None => why.push_str("；無層級建議"),
    }
    if requested.model.as_deref() != effective.model.as_deref()
        && let Some(model) = requested.model.as_deref()
    {
        why.push_str("；請求的模型 ");
        why.push_str(model);
        why.push_str(" 已被取代");
    }
    // Stored reasons stay in their recorded language; the template around
    // them is translated.
    if let Some(reason) = classification_reason {
        why.push('；');
        why.push_str(reason);
    }
    if let Some(reason) = tier_reason {
        why.push('；');
        why.push_str(reason);
    }
    why
}

fn explain_why(
    source: &wefton_feature_ports::model_choice::SelectionSource,
    requested: &wefton_feature_ports::model_choice::RequestedChoice,
    effective: &wefton_feature_ports::model_choice::EffectiveChoice,
    recommended_tier: Option<&wefton_feature_ports::model_choice::Tier>,
    classification_reason: Option<&str>,
    tier_reason: Option<&str>,
) -> String {
    format!(
        "{} / {}",
        explain_why_en(
            source,
            requested,
            effective,
            recommended_tier,
            classification_reason,
            tier_reason
        ),
        explain_why_zh(
            source,
            requested,
            effective,
            recommended_tier,
            classification_reason,
            tier_reason
        ),
    )
}

fn next_action_text(refused_gate: bool, admitted: bool, override_ref: &Option<String>) -> String {
    let (en, zh) = if refused_gate {
        (
            "resolve the refused gate before using this choice",
            "使用此選擇前請先解決被拒的門檻",
        )
    } else if !admitted {
        (
            "admit or revise the held proposal",
            "請核准或修訂暫緩的提案",
        )
    } else if override_ref.is_some() {
        (
            "honor the task override on this choice",
            "請遵守此選擇上的任務覆寫",
        )
    } else {
        (
            "proceed with the admitted runtime, model and effort",
            "請使用已核准的執行環境、模型與努力程度",
        )
    };
    format!("{en} / {zh}")
}

pub fn explain(
    saved_choice: &crate::explain::SavedChoice,
    check: Option<&wefton_feature_ports::batch_check::BatchCheck>,
    context: Option<&wefton_feature_ports::batch_check::FrozenBatchInputs>,
    alternatives: &[crate::explain::Alternative],
    gates: &[wefton_feature_ports::model_choice::Gate],
) -> Result<crate::explain::Explanation, wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::model_choice::GateOutcome;
    let admitted = matches!(saved_choice, crate::explain::SavedChoice::Admitted(_));
    let (
        choice_id,
        requested,
        effective,
        recommended_tier,
        classification_reason,
        tier_reason,
        selection_source,
        override_ref,
        policy_revision,
        evidence_refs,
    ) = match saved_choice {
        crate::explain::SavedChoice::Admitted(choice) => (
            choice.choice_id.clone(),
            choice.requested.clone(),
            choice.effective.clone(),
            choice.recommended_tier.clone(),
            choice.classification_reason.clone(),
            choice.tier_reason.clone(),
            choice.selection_source.clone(),
            choice.override_ref.clone(),
            choice.policy_revision,
            choice.evidence_refs.clone(),
        ),
        crate::explain::SavedChoice::HeldProposal(choice) => (
            choice.choice_id.clone(),
            choice.requested.clone(),
            choice.effective.clone(),
            choice.recommended_tier.clone(),
            choice.classification_reason.clone(),
            choice.tier_reason.clone(),
            choice.selection_source.clone(),
            choice.override_ref.clone(),
            choice.policy_revision,
            choice.evidence_refs.clone(),
        ),
    };
    let why = explain_why(
        &selection_source,
        &requested,
        &effective,
        recommended_tier.as_ref(),
        classification_reason.as_deref(),
        tier_reason.as_deref(),
    );
    let mut refs = evidence_refs;
    for gate in gates {
        refs.push(format!("gate:{}", gate.record_id));
    }
    refs.sort();
    refs.dedup();
    let refused_gate = gates
        .iter()
        .any(|gate| matches!(gate.outcome, GateOutcome::Refused));
    let next_action = next_action_text(refused_gate, admitted, &override_ref);
    Ok(crate::explain::Explanation {
        choice_id,
        requested,
        effective,
        recommended_tier,
        why,
        precedence: selection_source,
        override_ref,
        policy_revision,
        evidence_refs: refs,
        plan_ref: check.map(|check| crate::explain::PlanRef {
            id: check.plan_id.clone(),
            revision: check.plan_revision,
            hash: check.plan_hash.clone(),
        }),
        check_ref: check.map(|check| crate::explain::CheckRef {
            id: check.check_id.clone(),
            evaluated_at: check.evaluated_at,
            verdict: check.verdict.clone(),
            reason: Some(format!("batch verdict {}", verdict_name(&check.verdict))),
        }),
        money: check.map_or(
            crate::explain::MoneyProjection::Reason("no batch check; cost unknown".to_string()),
            |check| crate::explain::MoneyProjection::MoneyResult(check.money.clone()),
        ),
        quota: check.map_or(
            crate::explain::QuotaProjection {
                rows: Vec::new(),
                reason: Some("no batch check; quota unknown".to_string()),
            },
            |check| crate::explain::QuotaProjection {
                rows: check.windows.clone(),
                reason: None,
            },
        ),
        digest: context.map_or(
            crate::explain::DigestRef {
                id: None,
                observed_at: None,
                reason: Some("no frozen batch inputs".to_string()),
            },
            |context| match context.digests.last() {
                Some(digest) => crate::explain::DigestRef {
                    id: Some(digest.digest_id.clone()),
                    observed_at: Some(digest.created_at_utc),
                    reason: None,
                },
                None => crate::explain::DigestRef {
                    id: None,
                    observed_at: None,
                    reason: Some("frozen inputs carry no digest".to_string()),
                },
            },
        ),
        pacing: context.map_or(
            crate::explain::PacingRef {
                ids: Vec::new(),
                observed_at: None,
                reason: Some("no frozen batch inputs".to_string()),
            },
            |context| {
                let mut ids: Vec<String> = context.pacing.iter().map(pacing_id_of).collect();
                ids.sort();
                ids.dedup();
                let observed_at = context
                    .pacing
                    .iter()
                    .map(|candidate| {
                        candidate
                            .evidence_snapshot
                            .observed_at_utc
                            .max(candidate.created_at_utc)
                    })
                    .max();
                crate::explain::PacingRef {
                    ids,
                    observed_at,
                    reason: if context.pacing.is_empty() {
                        Some("frozen inputs carry no pacing candidates".to_string())
                    } else {
                        None
                    },
                }
            },
        ),
        alternatives: alternatives.to_vec(),
        next_action,
    })
}

fn explain_input_error(reason: &str, message: &str) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
    }
}

pub fn models_tiers(
    project_id: &str,
    actor: &str,
    tiers: &dyn wefton_feature_ports::model_choice::TierSource,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<crate::explain::TiersView, wefton_foundation::core_error::WeftonError> {
    if project_id.trim().is_empty() {
        return Err(explain_input_error(
            "invalid_project",
            "tiers project is required",
        ));
    }
    if actor.trim().is_empty() {
        return Err(explain_input_error(
            "invalid_actor",
            "tiers actor is required",
        ));
    }
    let projection = tiers.tiers(project_id, actor)?;
    let bindings = agents.bindings(project_id)?;
    let (_, policy) = crate::models_catalog::read_policy(state)?;
    let mut project_binding_ids: Vec<String> = bindings
        .iter()
        .map(|binding| binding.opaque_source_binding.clone())
        .collect();
    project_binding_ids.sort();
    project_binding_ids.dedup();
    let mut rows = Vec::new();
    for binding in &bindings {
        for association in &binding.pool_model_associations {
            let Some(model) = association.model_scope.clone() else {
                continue;
            };
            let bound = policy
                .catalog
                .iter()
                .any(|entry| entry.cli == binding.runtime_or_route_id && entry.model == model);
            rows.push(crate::explain::BindingProjectionRow {
                runtime_key: binding.runtime_or_route_id.clone(),
                canonical_model_id: model,
                bound,
            });
        }
    }
    rows.sort_by(|a, b| {
        (&a.runtime_key, &a.canonical_model_id).cmp(&(&b.runtime_key, &b.canonical_model_id))
    });
    rows.dedup();
    let task_tier_map = policy
        .task_tier_map
        .clone()
        .unwrap_or_else(wefton_model_rules::tiers::default_task_tier_map);
    let included = u64::try_from(projection.rows.len()).unwrap_or(u64::MAX);
    Ok(crate::explain::TiersView {
        version: 1,
        project_id: project_id.to_string(),
        scope: crate::explain::TiersScope::GlobalTiersProjectAuthorization,
        project_binding_ids,
        binding_projection: rows,
        tiers: projection,
        task_tier_map,
        coverage: crate::explain::ExplainCoverage {
            included,
            total: included,
            complete: true,
            reason: None,
        },
    })
}

fn refusal_error(
    refusal: &crate::explain::ExplainRefusal,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let (code, message, reason) = match refusal {
        crate::explain::ExplainRefusal::InvalidChoiceSelector => (
            ErrorCode::InvalidInput,
            "choice selector must name a task or run",
            "invalid_choice_selector",
        ),
        crate::explain::ExplainRefusal::ChoiceNotFound => (
            ErrorCode::NotFound,
            "no admitted choice matches the selector",
            "choice_not_found",
        ),
        crate::explain::ExplainRefusal::ModelsActorRefused => (
            ErrorCode::Forbidden,
            "choice actor is refused",
            "models_actor_refused",
        ),
    };
    WeftonError {
        code,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
    }
}

pub fn models_choice(
    project_id: &str,
    selector: &wefton_feature_ports::model_choice::ChoiceSelector,
    actor: &str,
    choices: &dyn wefton_feature_ports::model_choice::ChoiceSource,
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    _state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<crate::explain::ChoiceView, wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::model_choice::ChoiceSelector;
    let named = match selector {
        ChoiceSelector::Task(task) | ChoiceSelector::Run(task) => !task.trim().is_empty(),
    };
    if project_id.trim().is_empty() || !named {
        return Err(refusal_error(
            &crate::explain::ExplainRefusal::InvalidChoiceSelector,
        ));
    }
    if actor.trim().is_empty() {
        return Err(refusal_error(
            &crate::explain::ExplainRefusal::ModelsActorRefused,
        ));
    }
    let admitted = choices.admitted_choices(project_id, selector, actor)?;
    if admitted.is_empty() {
        return Err(refusal_error(
            &crate::explain::ExplainRefusal::ChoiceNotFound,
        ));
    }
    let mut explanations = Vec::with_capacity(admitted.len());
    for choice in &admitted {
        explanations.push(explain(
            &crate::explain::SavedChoice::Admitted(Box::new(choice.clone())),
            None,
            None,
            &[],
            &choice.gate_outcomes,
        )?);
    }
    let included = u64::try_from(admitted.len()).unwrap_or(u64::MAX);
    Ok(crate::explain::ChoiceView {
        version: 1,
        project_id: project_id.to_string(),
        selector: selector.clone(),
        choices: admitted,
        held_proposals: Vec::new(),
        explanations,
        coverage: crate::explain::ExplainCoverage {
            included,
            total: included,
            complete: true,
            reason: None,
        },
    })
}

#[derive(Clone)]
pub struct ModelChoiceService {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
}

pub fn model_choice_service(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> crate::explain::ModelChoiceService {
    ModelChoiceService { _state }
}

fn choice_refusal(reason: &str) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "First-run model choice refused".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
    }
}

impl wefton_feature_ports::model_choice::ChoiceSource for ModelChoiceService {
    fn select(
        &self,
        _request: &wefton_feature_ports::model_choice::ChoiceRequest,
        _tiers: &wefton_feature_ports::model_choice::TierProjection,
        _capability: &[wefton_contracts::usage_records::RuntimeCapabilityRecord],
        _gates: &[wefton_feature_ports::model_choice::Gate],
        _override: Option<&wefton_feature_ports::model_choice::TaskModelOverride>,
    ) -> Result<
        wefton_feature_ports::model_choice::ChoiceSelection,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_feature_ports::model_choice::{ChoiceOrigin, routing_snapshot};
        let snapshot = routing_snapshot(&_request.routing_context);

        if snapshot.routing_auto
            || snapshot.automatic.is_some()
            || snapshot.origin != ChoiceOrigin::Explicit
            || _override.is_some()
            || !snapshot.allowed_models.is_empty()
            || !snapshot.denied_models.is_empty()
            || !snapshot.restrictions_valid
            || !snapshot.pins.is_empty()
            || snapshot.tuning_pin_event_id.is_some()
            || _request.requested.tier.is_some()
            || _request.requested.require_tier
            || !snapshot.gate_expectations.is_empty()
            || !_gates.is_empty()
        {
            return Err(choice_refusal("choice_path_unsupported"));
        }
        let requested = &_request.requested;
        let (Some(runtime), Some(model)) =
            (requested.runtime_key.as_deref(), requested.model.as_deref())
        else {
            return Err(choice_refusal("explicit_spawn_choice_required"));
        };
        if runtime.is_empty()
            || model.is_empty()
            || requested.effort.as_deref().is_some_and(str::is_empty)
            || _request.project_id.is_empty()
            || _request.agent_id.is_empty()
            || _request.actor.is_empty()
            || _request.evaluation_id.is_empty()
            || snapshot.retained.runtime_key != runtime
            || snapshot.retained.model.as_deref() != Some(model)
            || snapshot.retained.effort != requested.effort
        {
            return Err(choice_refusal("explicit_spawn_choice_required"));
        }
        let (_, policy) = crate::models_catalog::read_policy(&*self._state)
            .map_err(|_| choice_refusal("catalog_unavailable"))?;
        let Some(row) = policy.catalog.iter().find(|row| {
            row.cli == runtime && (row.model == model || row.cli_id.as_deref() == Some(model))
        }) else {
            return Err(choice_refusal("model_not_in_catalog"));
        };
        if snapshot.retained.cli_id != row.cli_id
            || snapshot.retained.catalog_identity_reason.is_some()
            || snapshot.retained.tier.is_some()
        {
            return Err(choice_refusal("choice_path_unsupported"));
        }
        let Some(effort) = requested.effort.as_deref() else {
            return Err(choice_refusal("explicit_spawn_choice_required"));
        };
        if !row.efforts.iter().any(|value| value == effort) {
            return Err(choice_refusal("effort_not_in_model"));
        }
        wefton_model_rules::choice::select_choice(_request, _tiers, _capability, _gates, None, None)
    }
    fn admitted_choices(
        &self,
        _project_id: &str,
        _selector: &wefton_feature_ports::model_choice::ChoiceSelector,
        _actor: &str,
    ) -> Result<
        Vec<wefton_feature_ports::model_choice::AdmittedChoice>,
        wefton_foundation::core_error::WeftonError,
    > {
        retained_choices(&*self._state, _project_id, _selector)
    }
}

fn agent_string(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    key: &str,
) -> Option<String> {
    match fields.get(key) {
        Some(wefton_foundation::core_error::JsonValue::String(value)) if !value.is_empty() => {
            Some(value.clone())
        }
        _ => None,
    }
}

fn retained_choices(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    selector: &wefton_feature_ports::model_choice::ChoiceSelector,
) -> Result<
    Vec<wefton_feature_ports::model_choice::AdmittedChoice>,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_feature_ports::model_choice::{
        AdmittedStage, ChoiceSelector, EffectiveChoice, RequestedChoice, SelectionSource,
    };
    let store = state.project_store(project_id)?;
    let agents: Vec<wefton_state_ports::store::StoredRecord> = store
        .list("agents", &|_| true)?
        .into_iter()
        .filter(|row| agent_string(&row.fields, "projectId").as_deref() == Some(project_id))
        .collect();
    let wanted: Option<Vec<String>> = match selector {
        ChoiceSelector::Task(task_id) => {
            let task = store.get("tasks", task_id)?;
            let Some(task) = task else {
                return Ok(Vec::new());
            };
            if agent_string(&task.fields, "projectId").as_deref() != Some(project_id) {
                return Ok(Vec::new());
            }
            Some(
                ["assignee", "reviewerAgentId"]
                    .into_iter()
                    .filter_map(|key| agent_string(&task.fields, key))
                    .collect(),
            )
        }
        ChoiceSelector::Run(run_id) => {
            let mut ids: Vec<String> = store
                .list("host-run-records", &|_| true)?
                .iter()
                .filter(|row| {
                    agent_string(&row.fields, "projectId").as_deref() == Some(project_id)
                        && agent_string(&row.fields, "runId").as_deref() == Some(run_id.as_str())
                })
                .filter_map(|row| agent_string(&row.fields, "agentId"))
                .collect();
            ids.sort();
            ids.dedup();
            Some(ids)
        }
    };
    let wanted = wanted.unwrap_or_default();
    let (_, policy) = crate::models_catalog::read_policy(state).unwrap_or_else(|_| {
        (
            0,
            wefton_model_rules::model_policy::ModelPolicy {
                catalog: Vec::new(),
                assignments: wefton_model_rules::model_policy::ModelAssignments {
                    leader: None,
                    runtimes: std::collections::BTreeMap::new(),
                },
                leader_agent_id: None,
                agent_overrides: std::collections::BTreeMap::new(),
                task_tier_map: None,
                revision: 0,
                allowed_models: Vec::new(),
                denied_models: Vec::new(),
            },
        )
    });
    let mut choices = Vec::new();
    for row in agents
        .iter()
        .filter(|row| wanted.iter().any(|id| id == &row.id))
    {
        let Some(runtime) = agent_string(&row.fields, "runtimePluginId") else {
            continue;
        };
        let model =
            agent_string(&row.fields, "modelId").or_else(|| agent_string(&row.fields, "model"));
        let effort = agent_string(&row.fields, "effort");
        let Some(created) = agent_string(&row.fields, "createdAt")
            .and_then(|at| wefton_foundation::runtime_time::parse_iso_time(&at))
        else {
            continue;
        };
        let run_id = match &row.fields.get("currentTurn") {
            Some(wefton_foundation::core_error::JsonValue::Object(turn)) => {
                agent_string(turn, "runId").unwrap_or_default()
            }
            _ => String::new(),
        };
        // Historical explanations read the spawn-time choice record only.
        // The current catalog is never consulted: for agents spawned before
        // the record existed, the tier stays absent and the choice states
        // plainly that it was not recorded at spawn.
        let record = match row.fields.get("choiceRecord") {
            Some(wefton_foundation::core_error::JsonValue::Object(record)) => Some(record),
            _ => None,
        };
        let recorded_reason = record.and_then(|record| agent_string(record, "reason"));
        let recorded = recorded_reason.is_some();
        let (
            recommended_tier,
            tier_reason,
            recorded_cli_id,
            catalog_identity_reason,
            classification_reason,
            selection_source,
        ) = if let (Some(record), Some(reason)) = (record, recorded_reason.clone()) {
            let tier = agent_string(record, "tier").and_then(|name| tier_from_name(&name));
            (
                tier.clone(),
                tier.map(|_| "tier recorded at spawn".to_string()),
                agent_string(record, "cliId"),
                None,
                Some(reason),
                SelectionSource::SpawnRecorded,
            )
        } else {
            (
                None,
                None,
                None,
                Some("choice_not_recorded_at_spawn".to_string()),
                Some("the spawn-time choice was not recorded".to_string()),
                SelectionSource::Reconstructed,
            )
        };
        let model = if recorded {
            record
                .and_then(|record| agent_string(record, "model"))
                .or(model)
        } else {
            model
        };
        let effort = if recorded {
            record
                .and_then(|record| agent_string(record, "effort"))
                .or(effort)
        } else {
            effort
        };
        let runtime = if recorded {
            record
                .and_then(|record| agent_string(record, "runtime"))
                .unwrap_or(runtime)
        } else {
            runtime
        };
        let choice_id = agent_string(&row.fields, "admittedChoiceId")
            .unwrap_or_else(|| format!("retained:{}", row.id));
        let content = format!(
            "{}\0{}\0{}",
            runtime,
            model.as_deref().unwrap_or(""),
            effort.as_deref().unwrap_or("")
        );
        let mut evidence_refs = vec![format!("agent:{}", row.id)];
        if recorded {
            evidence_refs.push(format!("spawn-choice:{}", row.id));
        }
        choices.push(wefton_feature_ports::model_choice::AdmittedChoice {
            version: 1,
            choice_id,
            stage: AdmittedStage::Admitted,
            proposed_choice_id: format!("retained-proposal:{}", row.id),
            proposed_body_hash: wefton_foundation::sha256_hex(content.as_bytes()),
            actual_request_id: String::new(),
            request_message_id: String::new(),
            task_id: match selector {
                ChoiceSelector::Task(task_id) => Some(task_id.clone()),
                ChoiceSelector::Run(_) => None,
            },
            run_id,
            admitted_at: created,
            requested: RequestedChoice {
                task_type: None,
                tier: None,
                runtime_key: Some(runtime.clone()),
                model: model.clone(),
                effort: effort.clone(),
                require_tier: false,
                task_class: None,
            },
            effective: EffectiveChoice {
                task_type: None,
                tier: recommended_tier.clone(),
                runtime_key: runtime,
                model: model.clone(),
                cli_id: recorded_cli_id,
                catalog_identity_reason,
                effort,
            },
            recommended_tier,
            classification_reason,
            tier_reason,
            selection_source,
            override_ref: None,
            actor: agent_string(&row.fields, "spawnedByAgentId")
                .map(|id| format!("agent:{id}"))
                .unwrap_or_else(|| "unknown".to_string()),
            policy_revision: policy.revision,
            map_version: 0,
            registry_revision: String::new(),
            evidence_refs,
            gate_outcomes: Vec::new(),
            proposed_at: created,
            association: None,
        });
    }
    choices.sort_by(|a, b| a.choice_id.cmp(&b.choice_id));
    Ok(choices)
}

impl wefton_feature_ports::model_choice::BatchPlanSource for ModelChoiceService {
    fn normalize_plan(
        &self,
        _input: &wefton_feature_ports::model_choice::BatchPlan,
    ) -> Result<
        wefton_feature_ports::model_choice::BatchPlan,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(deferred_refusal("batch_plan_not_in_first_release"))
    }
}
