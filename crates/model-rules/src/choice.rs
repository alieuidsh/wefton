mod manual_select;
mod manual_source;
mod manual_validate;
mod manual_wire;

pub fn select_choice(
    _request: &wefton_feature_ports::model_choice::ChoiceRequest,
    _tiers: &wefton_feature_ports::model_choice::TierProjection,
    _capability: &[wefton_contracts::usage_records::RuntimeCapabilityRecord],
    _gates: &[wefton_feature_ports::model_choice::Gate],
    _task_override: Option<&wefton_feature_ports::model_choice::TaskModelOverride>,
    _tuned: Option<&wefton_feature_ports::model_tuning::TuningDecision>,
) -> Result<
    wefton_feature_ports::model_choice::ChoiceSelection,
    wefton_foundation::core_error::WeftonError,
> {
    manual_select::select(
        _request,
        _tiers,
        _capability,
        _gates,
        _task_override,
        _tuned,
    )
}

pub fn validate_proposed_choice(
    _choice: &wefton_feature_ports::model_choice::ProposedChoice,
    _tiers: &wefton_feature_ports::model_choice::TierProjection,
    _request: &wefton_feature_ports::model_choice::ChoiceRequest,
    _task_override: Option<&wefton_feature_ports::model_choice::TaskModelOverride>,
    _tuned: Option<&wefton_feature_ports::model_tuning::TuningDecision>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    manual_validate::validate(_choice, _tiers, _request, _task_override, _tuned)
}

pub fn tier_reason_required(
    _requested_tier: Option<wefton_feature_ports::model_choice::Tier>,
    _recommended_tier: Option<wefton_feature_ports::model_choice::Tier>,
    _tier_reason: Option<&str>,
    _require_tier: bool,
) -> bool {
    manual_validate::tier_reason_required(
        _requested_tier,
        _recommended_tier,
        _tier_reason,
        _require_tier,
    )
}
