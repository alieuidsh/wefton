#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayProviderConfig {
    pub provider_id: String,
    pub model_id: String,
    pub per_provider_cap: Option<wefton_feature_ports::model_choice::Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayConfig {
    pub enabled: bool,
    pub providers: Vec<crate::gateway_config::GatewayProviderConfig>,
    pub monthly_cap: Option<wefton_feature_ports::model_choice::Decimal>,
}

fn config_error(reason: &str, message: &str) -> wefton_foundation::core_error::WeftonError {
    crate::model_policy::policy_error(reason, message)
}

fn secret_error() -> wefton_foundation::core_error::WeftonError {
    config_error(
        "gateway_config_secret",
        "gateway_config_secret: gateway config refuses a credential-looking field",
    )
}

fn invalid_error() -> wefton_foundation::core_error::WeftonError {
    config_error(
        "gateway_config_invalid",
        "gateway_config_invalid: gateway config is invalid",
    )
}

fn scan_secrets(value: &wefton_foundation::core_error::JsonValue) -> bool {
    use wefton_foundation::core_error::JsonValue;
    match value {
        JsonValue::String(text) => crate::gateway_oxllm::credential_looking(text),
        JsonValue::Array(items) => items.iter().any(scan_secrets),
        JsonValue::Object(entries) => entries
            .iter()
            .any(|(key, item)| crate::gateway_oxllm::credential_looking(key) || scan_secrets(item)),
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => false,
    }
}

fn known_ids()
-> Result<std::collections::BTreeSet<String>, wefton_foundation::core_error::WeftonError> {
    Ok(crate::gateway_oxllm::provider_table()?
        .into_iter()
        .map(|row| row.id)
        .collect())
}

fn decimal_cap(
    value: Option<&wefton_foundation::core_error::JsonValue>,
) -> Result<
    Option<wefton_feature_ports::model_choice::Decimal>,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_foundation::core_error::JsonValue;
    let Some(value) = value else {
        return Ok(None);
    };
    let JsonValue::String(text) = value else {
        return Err(invalid_error());
    };
    let cap = wefton_feature_ports::model_choice::decimal(text).map_err(|_| invalid_error())?;
    let zero = wefton_feature_ports::model_choice::decimal("0").map_err(|_| invalid_error())?;
    if cap < zero {
        return Err(invalid_error());
    }
    Ok(Some(cap))
}

pub fn parse_gateway_config(
    value: &wefton_foundation::core_error::JsonValue,
) -> Result<crate::gateway_config::GatewayConfig, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    if scan_secrets(value) {
        return Err(secret_error());
    }
    let JsonValue::Object(root) = value else {
        return Err(invalid_error());
    };
    for key in root.keys() {
        if key != "enabled" && key != "providers" && key != "monthly_cap" {
            return Err(invalid_error());
        }
    }
    let JsonValue::Bool(enabled) = root.get("enabled").ok_or_else(invalid_error)? else {
        return Err(invalid_error());
    };
    let JsonValue::Array(rows) = root.get("providers").ok_or_else(invalid_error)? else {
        return Err(invalid_error());
    };
    let ids = known_ids()?;
    let mut providers = Vec::new();
    for row in rows {
        let JsonValue::Object(entry) = row else {
            return Err(invalid_error());
        };
        for key in entry.keys() {
            if key != "provider_id" && key != "model_id" && key != "per_provider_cap" {
                return Err(invalid_error());
            }
        }
        let Some(JsonValue::String(provider_id)) = entry.get("provider_id") else {
            return Err(invalid_error());
        };
        let Some(JsonValue::String(model_id)) = entry.get("model_id") else {
            return Err(invalid_error());
        };
        if provider_id.is_empty() || model_id.is_empty() || !ids.contains(provider_id) {
            return Err(invalid_error());
        }
        providers.push(crate::gateway_config::GatewayProviderConfig {
            provider_id: provider_id.clone(),
            model_id: model_id.clone(),
            per_provider_cap: decimal_cap(entry.get("per_provider_cap"))?,
        });
    }
    Ok(crate::gateway_config::GatewayConfig {
        enabled: *enabled,
        providers,
        monthly_cap: decimal_cap(root.get("monthly_cap"))?,
    })
}

pub(crate) fn validate_config_against_ids(
    config: &crate::gateway_config::GatewayConfig,
    ids: &std::collections::BTreeSet<String>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    for entry in &config.providers {
        if crate::gateway_oxllm::credential_looking(&entry.provider_id)
            || crate::gateway_oxllm::credential_looking(&entry.model_id)
        {
            return Err(secret_error());
        }
    }
    let zero = wefton_feature_ports::model_choice::decimal("0").map_err(|_| invalid_error())?;
    for entry in &config.providers {
        if entry.provider_id.is_empty()
            || entry.model_id.is_empty()
            || !ids.contains(&entry.provider_id)
        {
            return Err(invalid_error());
        }
        if entry
            .per_provider_cap
            .as_ref()
            .is_some_and(|cap| *cap < zero)
        {
            return Err(invalid_error());
        }
    }
    if config.monthly_cap.as_ref().is_some_and(|cap| *cap < zero) {
        return Err(invalid_error());
    }
    Ok(())
}

pub fn validate_gateway_config(
    config: &crate::gateway_config::GatewayConfig,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let ids = known_ids()?;
    validate_config_against_ids(config, &ids)
}
