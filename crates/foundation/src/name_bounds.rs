use crate::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

const AGENT_NAME_MAX: usize = 64;
const MAX_REPORT_ITEMS: usize = 100;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

fn invalid(message: String, reason: Option<&str>) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    if let Some(reason) = reason {
        details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    }
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details,
    }
}

pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2028}'
    ) || matches!(
        c,
        '\u{2029}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

fn integer_value(value: &JsonValue) -> Option<i128> {
    match value {
        JsonValue::Number(JsonNumber::Signed(n)) => Some(i128::from(*n)),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(i128::from(*n)),
        JsonValue::Number(JsonNumber::Float(f))
            if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e38 =>
        {
            Some(*f as i128)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Identifier {
    text: String,
}

pub fn check_identifier(
    identifier: &str,
) -> Result<crate::name_bounds::Identifier, crate::core_error::WeftonError> {
    let valid = (1..=128).contains(&identifier.len())
        && identifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b));
    if !valid {
        return Err(invalid(
            "identifier must match /^[A-Za-z0-9._:-]{1,128}$/".to_string(),
            None,
        ));
    }
    Ok(Identifier {
        text: identifier.to_string(),
    })
}

pub fn identifier_text(identifier: &crate::name_bounds::Identifier) -> &str {
    &identifier.text
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AgentName {
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Check {
    pub name: String,
    pub exit_code: i64,
}

pub fn check_agent_name(
    name: &str,
) -> Result<crate::name_bounds::AgentName, crate::core_error::WeftonError> {
    let portable = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if name.is_empty() || !portable || name.len() > AGENT_NAME_MAX {
        let message = format!(
            "name must be 1 to {AGENT_NAME_MAX} characters of letters, digits, . _ - (reason: name_invalid)"
        );
        return Err(invalid(message, Some("name_invalid")));
    }
    let id_shaped = name.split_once('_').is_some_and(|(prefix, hex)| {
        !prefix.is_empty()
            && prefix.bytes().all(|b| b.is_ascii_lowercase())
            && hex.len() >= 4
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    });
    if id_shaped {
        let message = "a name must not look like an id (a lowercase prefix, _ and hex digits) (reason: name_looks_like_id)";
        return Err(invalid(message.to_string(), Some("name_looks_like_id")));
    }
    Ok(AgentName {
        text: name.to_string(),
    })
}

pub fn agent_name_text(name: &crate::name_bounds::AgentName) -> &str {
    &name.text
}

pub fn require_string(
    value: &crate::core_error::JsonValue,
    name: &str,
) -> Result<String, crate::core_error::WeftonError> {
    match value {
        JsonValue::String(text) if !text.chars().all(is_js_space) => Ok(text.clone()),
        _ => Err(invalid(format!("{name} must be a non-empty string"), None)),
    }
}

pub fn require_text(
    value: &crate::core_error::JsonValue,
    name: &str,
    max: usize,
) -> Result<String, crate::core_error::WeftonError> {
    let text = require_string(value, name)?;
    if text.encode_utf16().count() > max {
        return Err(invalid(
            format!("{name} must be at most {max} characters"),
            None,
        ));
    }
    Ok(text)
}

pub fn require_int(
    value: &crate::core_error::JsonValue,
    name: &str,
    min: i64,
    max: Option<i64>,
) -> Result<i64, crate::core_error::WeftonError> {
    let max = max.unwrap_or(MAX_SAFE_INTEGER);
    match integer_value(value).map(i64::try_from) {
        Some(Ok(n)) if n >= min && n <= max => Ok(n),
        _ => Err(invalid(
            format!("{name} must be an integer in [{min}, {max}]"),
            None,
        )),
    }
}

pub fn validate_checks(
    checks: &crate::core_error::JsonValue,
) -> Result<Vec<crate::name_bounds::Check>, crate::core_error::WeftonError> {
    let items = match checks {
        JsonValue::Array(items)
            if items.len() <= MAX_REPORT_ITEMS
                && items
                    .iter()
                    .all(|item| matches!(item, JsonValue::Object(_))) =>
        {
            items
        }
        _ => {
            let message = format!("checks must be an array of at most {MAX_REPORT_ITEMS} objects");
            return Err(invalid(message, None));
        }
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let JsonValue::Object(map) = item else {
            continue;
        };
        let name = map.get("name").and_then(|v| require_string(v, "name").ok());
        let exit_code = map
            .get("exitCode")
            .and_then(integer_value)
            .and_then(|n| i64::try_from(n).ok());
        match (name, exit_code) {
            (Some(name), Some(exit_code)) => out.push(Check { name, exit_code }),
            _ => {
                return Err(invalid(
                    "each check needs a name and an integer exitCode".to_string(),
                    None,
                ));
            }
        }
    }
    Ok(out)
}

pub fn agent_name_max() -> usize {
    AGENT_NAME_MAX
}

pub fn max_description_chars() -> usize {
    10000
}

pub fn max_criteria() -> usize {
    50
}

pub fn max_criterion_chars() -> usize {
    2000
}

pub fn max_dependencies() -> usize {
    50
}

pub fn max_report_items() -> usize {
    MAX_REPORT_ITEMS
}

pub fn max_permissions() -> usize {
    50
}

pub fn max_permission_chars() -> usize {
    200
}

pub fn max_model_id_chars() -> usize {
    200
}

pub fn max_worktree_chars() -> usize {
    1024
}

pub fn max_required_checks() -> usize {
    20
}
