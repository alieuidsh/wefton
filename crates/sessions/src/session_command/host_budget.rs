use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

pub(super) const DEFAULT_OPERATION_BUDGET_MS: u64 = 21_600_000;

pub(super) fn resolve(limits: &JsonValue) -> Result<u64, WeftonError> {
    let invalid = || WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "session operation budget is invalid".into(),
        details: [(
            "reason".into(),
            JsonValue::String("turn_operation_budget_invalid".into()),
        )]
        .into_iter()
        .collect(),
    };
    let JsonValue::Object(root) = limits else {
        return Err(invalid());
    };
    let Some(timeouts) = root.get("timeouts") else {
        return Ok(DEFAULT_OPERATION_BUDGET_MS);
    };
    let JsonValue::Object(timeouts) = timeouts else {
        return Err(invalid());
    };
    match timeouts.get("totalMs") {
        None | Some(JsonValue::Null) => Ok(DEFAULT_OPERATION_BUDGET_MS),
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) if *value > 0 => Ok(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value > 0 => Ok(*value as u64),
        _ => Err(invalid()),
    }
}

pub(super) fn resolve_requested(
    limits: &JsonValue,
    requested: Option<u64>,
) -> Result<u64, WeftonError> {
    let policy = resolve(limits)?;
    match requested {
        Some(0) => Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "session operation budget is invalid".into(),
            details: [(
                "reason".into(),
                JsonValue::String("turn_operation_budget_invalid".into()),
            )]
            .into(),
        }),
        Some(value) => Ok(value.min(policy)),
        None => Ok(policy),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolves_explicit_budget_and_single_default() {
        let limits = JsonValue::Object(
            [(
                "timeouts".into(),
                JsonValue::Object(
                    [(
                        "totalMs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(9_000)),
                    )]
                    .into_iter()
                    .collect(),
                ),
            )]
            .into_iter()
            .collect(),
        );
        assert_eq!(resolve(&limits).unwrap(), 9_000);
        assert_eq!(resolve_requested(&limits, Some(1_200)).unwrap(), 1_200);
        assert_eq!(resolve_requested(&limits, Some(12_000)).unwrap(), 9_000);
        assert_eq!(
            resolve_requested(&limits, Some(0)).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            resolve(&JsonValue::Object(Default::default())).unwrap(),
            DEFAULT_OPERATION_BUDGET_MS
        );
        assert_eq!(
            resolve(&JsonValue::Null).unwrap_err().code,
            ErrorCode::IntegrityFailure
        );
    }
}
