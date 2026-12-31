#[derive(Clone, PartialEq)]
pub struct GatewayRequest {
    pub run_id: String,
    pub runtime_id: String,
    pub body: wefton_foundation::core_error::JsonValue,
    pub effect: wefton_feature_ports::intake::EffectEvidence,
}

impl std::fmt::Debug for GatewayRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayRequest")
            .field("run_id", &self.run_id)
            .field("runtime_id", &self.runtime_id)
            .field("body", &format_args!("<redacted>"))
            .field("effect", &self.effect.decision_id)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayBudgets {
    pub per_provider: Vec<wefton_model_rules::gateway_policy::ProviderSpending>,
    pub monthly: wefton_feature_ports::model_choice::Decimal,
    pub api_billed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayOutcome {
    Served {
        provider: String,
        attempted: Vec<String>,
    },
    Refused(wefton_model_rules::gateway_policy::GatewayRefusal),
    RefusedWithCap {
        refusal: wefton_model_rules::gateway_policy::GatewayRefusal,
        cap_usd: wefton_feature_ports::model_choice::Decimal,
        period_reset: std::time::SystemTime,
        attempted: Vec<String>,
    },
    Timeout {
        provider: String,
    },
}

fn gateway_refusal(reason: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
    }
}

pub fn gateway_attempt_deadline()
-> Result<std::time::Duration, wefton_foundation::core_error::WeftonError> {
    Err(gateway_refusal("gateway_not_in_first_release"))
}

pub fn gateway_request_deadline()
-> Result<std::time::Duration, wefton_foundation::core_error::WeftonError> {
    Err(gateway_refusal("gateway_not_in_first_release"))
}

pub fn load_gateway_config(
    _state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<
    wefton_model_rules::gateway_config::GatewayConfig,
    wefton_foundation::core_error::WeftonError,
> {
    Err(gateway_refusal("gateway_not_in_first_release"))
}

pub fn execute_gateway_request(
    _request: &crate::gateway::GatewayRequest,
    _config: &wefton_model_rules::gateway_config::GatewayConfig,
    _budgets: &crate::gateway::GatewayBudgets,
    _http: &dyn wefton_execution_ports::http::HttpPort,
    _credentials: &dyn wefton_state_ports::credentials::CredentialPort,
    _context: &wefton_contracts::usage_records::UsageLaunchContext,
    _effects: &dyn wefton_feature_ports::intake::EffectAuthorization,
) -> Result<crate::gateway::GatewayOutcome, wefton_foundation::core_error::WeftonError> {
    Err(gateway_refusal("gateway_not_in_first_release"))
}
