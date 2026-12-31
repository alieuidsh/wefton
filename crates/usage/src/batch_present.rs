#[derive(Debug, Clone, PartialEq)]
pub struct BatchOutput {
    pub human: Vec<String>,
    pub json: wefton_foundation::core_error::JsonValue,
}

pub fn render_batch(
    _check: &wefton_feature_ports::batch_check::BatchCheck,
    _language: wefton_contracts::usage_check_records::Language,
    _zone: &wefton_usage_rules::present::DisplayZone,
) -> Result<crate::batch_present::BatchOutput, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "usage_preview_not_in_first_release".into(),
            ),
        )]),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchCheckService;

impl wefton_feature_ports::batch_check::BatchCheckSource for BatchCheckService {
    fn evaluate(
        &self,
        _plan: &wefton_feature_ports::model_choice::BatchPlan,
        _frozen_inputs: &wefton_feature_ports::batch_check::FrozenBatchInputs,
    ) -> Result<
        wefton_feature_ports::batch_check::BatchCheck,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "not supported in this release".into(),
            details: std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_batch_evaluate_not_in_first_release".into(),
                ),
            )]),
        })
    }
}
