use wefton_feature_ports::model_choice::Decimal;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSpending {
    pub provider_id: String,
    pub spent_usd: wefton_feature_ports::model_choice::Decimal,
    pub period_start: std::time::SystemTime,
    pub period_reset: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayRefusal {
    Disabled,
    SubscriptionBilled,
    MonthlyCapReached,
    ProvidersExhausted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewaySelection {
    pub provider_id: Option<String>,
    pub refusal: Option<crate::gateway_policy::GatewayRefusal>,
}

fn zero_spent() -> Decimal {
    wefton_feature_ports::model_choice::decimal("0").expect("constant zero decimal")
}

fn spent_for_provider(spending: &[ProviderSpending], provider_id: &str) -> Decimal {
    spending
        .iter()
        .find(|row| row.provider_id == provider_id)
        .map(|row| row.spent_usd.clone())
        .unwrap_or_else(zero_spent)
}

fn provider_can_serve(per_provider_cap: &Option<Decimal>, spent_usd: &Decimal) -> bool {
    match per_provider_cap {
        None => true,
        Some(cap) => spent_usd < cap,
    }
}

fn refusal_selection(refusal: GatewayRefusal) -> GatewaySelection {
    GatewaySelection {
        provider_id: None,
        refusal: Some(refusal),
    }
}

pub fn choose_gateway_provider(
    config: &crate::gateway_config::GatewayConfig,
    spending: &[crate::gateway_policy::ProviderSpending],
    monthly_spent: &wefton_feature_ports::model_choice::Decimal,
    api_billed: bool,
) -> Result<crate::gateway_policy::GatewaySelection, wefton_foundation::core_error::WeftonError> {
    if !config.enabled {
        return Ok(refusal_selection(GatewayRefusal::Disabled));
    }
    if !api_billed {
        return Ok(refusal_selection(GatewayRefusal::SubscriptionBilled));
    }
    if let Some(monthly_cap) = &config.monthly_cap
        && monthly_spent >= monthly_cap
    {
        return Ok(refusal_selection(GatewayRefusal::MonthlyCapReached));
    }
    for provider in &config.providers {
        let spent_usd = spent_for_provider(spending, &provider.provider_id);
        if provider_can_serve(&provider.per_provider_cap, &spent_usd) {
            return Ok(GatewaySelection {
                provider_id: Some(provider.provider_id.clone()),
                refusal: None,
            });
        }
    }
    Ok(refusal_selection(GatewayRefusal::ProvidersExhausted))
}

pub fn gateway_route_permitted(
    config: &crate::gateway_config::GatewayConfig,
    api_billed: bool,
) -> bool {
    config.enabled && api_billed
}
