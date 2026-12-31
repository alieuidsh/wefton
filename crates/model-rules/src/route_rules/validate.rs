use super::{ApiRoute, ApiRouteInput};
use wefton_foundation::core_error::{JsonValue, WeftonError};

fn invalid(field: &str) -> WeftonError {
    let message = match field {
        "provider" | "model" => "provider and model must be valid ids",
        "key_env" => "key-env must be a valid environment variable name",
        "key_target" => "key-target must be a valid environment variable name",
        "base_url" => "base-url must be a valid HTTPS URL",
        "hosts" => "host must be a plain lower-case domain",
        "context_window" => "context-window must be a positive integer",
        "allowed_models" => "allowed model must be a valid id",
        _ => "runtime id must be a valid id",
    };
    let mut error = crate::model_policy::policy_error("api_route_invalid", message);
    error
        .details
        .insert("field".into(), JsonValue::String(field.into()));
    error
}

fn id(value: &str, model: bool) -> bool {
    let mut bytes = value.bytes();
    value.len() <= 101
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || (model && b == b'@'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b) || (model && b == b'@'))
}

fn key(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= 64
        && bytes.next().is_some_and(|b| b.is_ascii_uppercase())
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn host(value: &str) -> bool {
    let alphanumeric = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    !value.is_empty()
        && value.len() <= 253
        && value.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && part.bytes().next().is_some_and(alphanumeric)
                && part.bytes().last().is_some_and(alphanumeric)
                && part.bytes().all(|b| alphanumeric(b) || b == b'-')
        })
        && !(value.split('.').count() == 4
            && value
                .split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())))
}

pub(crate) fn https_host(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    if bytes.iter().any(u8::is_ascii_control)
        || bytes.first().is_some_and(u8::is_ascii_whitespace)
        || bytes.last().is_some_and(u8::is_ascii_whitespace)
        || !value.get(..8)?.eq_ignore_ascii_case("https://")
    {
        return None;
    }
    let authority = value.get(8..)?.split(['/', '?', '#']).next()?;
    if authority.is_empty() || !authority.is_ascii() || authority.contains('@') {
        return None;
    }
    let (hostname, port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        let suffix = authority.get(close + 1..)?;
        let port = if suffix.is_empty() {
            None
        } else {
            Some(suffix.strip_prefix(':')?)
        };
        (authority.get(..=close)?, port)
    } else if let Some((hostname, port)) = authority.rsplit_once(':') {
        (hostname, Some(port))
    } else {
        (authority, None)
    };
    if hostname.is_empty()
        || port.is_some_and(|p| {
            p.is_empty()
                || p.len() > 5
                || !p.bytes().all(|b| b.is_ascii_digit())
                || p.parse::<u16>().is_err()
        })
    {
        return None;
    }
    Some(hostname.to_ascii_lowercase())
}

fn actor(actor: &str) -> Result<(), WeftonError> {
    let valid = actor.strip_prefix("human:").is_some_and(|v| {
        !v.is_empty()
            && !v
                .chars()
                .any(|c| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
    });
    if valid {
        Ok(())
    } else {
        Err(crate::model_policy::policy_error(
            "api_route_actor_required",
            "api-route writes need --actor human:<name>",
        ))
    }
}

pub(super) fn clear(runtime: Option<&str>, name: &str) -> Result<(), WeftonError> {
    actor(name)?;
    if runtime.is_some_and(|v| !id(v, false)) {
        return Err(invalid("runtime_id"));
    }
    Ok(())
}

pub(super) fn input(input: &ApiRouteInput) -> Result<ApiRoute, WeftonError> {
    actor(&input.actor)?;
    if input.provider_id.is_empty() || input.model_id.is_empty() {
        return Err(crate::model_policy::policy_error(
            "api_route_provider_model_required",
            "api-route set needs --provider <id> and --model <id>",
        ));
    }
    if input.no_key
        && (input.key_env.as_ref().is_some_and(|v| !v.is_empty())
            || input.key_target.as_ref().is_some_and(|v| !v.is_empty()))
    {
        return Err(crate::model_policy::policy_error(
            "api_route_no_key_conflict",
            "api-route set cannot combine --no-key with --key-env or --key-target",
        ));
    }
    if !id(&input.provider_id, false) {
        return Err(invalid("provider"));
    }
    if !id(&input.model_id, true) {
        return Err(invalid("model"));
    }
    let prefix = format!("{}/", input.provider_id);
    let normalize = |v: &str| v.strip_prefix(&prefix).unwrap_or(v).to_string();
    let model = normalize(&input.model_id);
    let key_env = if input.no_key {
        None
    } else {
        Some(input.key_env.clone().unwrap_or_else(|| {
            let provider: String = input
                .provider_id
                .to_ascii_uppercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            format!("{provider}_API_KEY")
        }))
    };
    if key_env.as_ref().is_some_and(|v| !key(v)) {
        return Err(invalid("key_env"));
    }
    if input.key_target.as_ref().is_some_and(|v| !key(v)) {
        return Err(invalid("key_target"));
    }
    let mut hosts = input.hosts.clone();
    if let Some(url) = &input.base_url {
        hosts.push(https_host(url).ok_or_else(|| invalid("base_url"))?);
    }
    let mut unique_hosts = Vec::new();
    for value in hosts {
        if !host(&value) {
            return Err(invalid("hosts"));
        }
        if !unique_hosts.contains(&value) {
            unique_hosts.push(value);
        }
    }
    if input
        .context_window
        .is_some_and(|v| v == 0 || v > 9_007_199_254_740_991)
    {
        return Err(invalid("context_window"));
    }
    let mut allowed = vec![model.clone()];
    for item in &input.allowed_models {
        let item = normalize(item);
        if !allowed.contains(&item) {
            allowed.push(item);
        }
    }
    if allowed.iter().any(|v| !id(v, true)) {
        return Err(invalid("allowed_models"));
    }
    if input.runtime_id.as_deref().is_some_and(|v| !id(v, false)) {
        return Err(invalid("runtime_id"));
    }
    Ok(ApiRoute {
        runtime_id: input.runtime_id.clone(),
        provider_id: input.provider_id.clone(),
        model_id: model,
        allowed_models: allowed,
        allow_discovered: input.allow_discovered,
        base_url: input.base_url.clone(),
        context_window: input.context_window,
        key_env,
        key_target: input.key_target.clone(),
        no_key: input.no_key,
        hosts: unique_hosts,
    })
}
