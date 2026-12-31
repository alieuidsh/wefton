pub(super) fn invalid(key: &str, reason: &str) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let mut details = std::collections::BTreeMap::from([(
        "reason".into(),
        JsonValue::String("usage_limits_invalid".into()),
    )]);
    if !key.is_empty() {
        details.insert("key".into(), JsonValue::String(key.into()));
    }
    let suffix = if key.is_empty() {
        String::new()
    } else {
        format!(".{key}")
    };
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("policy.limits.usage{suffix} {reason}"),
        details,
    }
}

pub(super) fn boolean(
    value: &wefton_foundation::core_error::JsonValue,
    key: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    match value {
        wefton_foundation::core_error::JsonValue::Bool(v) => Ok(*v),
        _ => Err(invalid(key, "must be a boolean")),
    }
}

pub(super) fn number(
    value: &wefton_foundation::core_error::JsonValue,
    key: &str,
    min: u32,
    max: u32,
) -> Result<u32, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as V;
    match value {
        V::Number(number) => number
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (min..=max).contains(n)),
        _ => None,
    }
    .ok_or_else(|| invalid(key, &format!("must be a whole number from {min} to {max}")))
}

pub(super) fn runtime_list(
    value: &wefton_foundation::core_error::JsonValue,
    key: &str,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as V;
    let msg = if key == "idle_reminder.runtimes" {
        "must be null or a list of plugin ids"
    } else {
        "must be a list of plugin ids"
    };
    if let V::Array(values) = value {
        let mut ids = Vec::new();
        if values.len() <= 16 {
            for value in values {
                let V::String(id) = value else {
                    return Err(invalid(key, msg));
                };
                let bytes = id.as_bytes();
                if bytes.is_empty()
                    || bytes.len() > 128
                    || !bytes[0].is_ascii_alphanumeric()
                    || !bytes
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b'-'))
                {
                    return Err(invalid(key, msg));
                }
                ids.push(id.clone());
            }
            return Ok(ids);
        }
    }
    Err(invalid(key, msg))
}
