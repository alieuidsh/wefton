use super::{JsonValue, Outcome, bad, int, obj, unknown};

const KEYS: [&str; 2] = ["max_model_calls", "max_tokens"];

pub(super) fn validate(value: &JsonValue) -> Outcome {
    let Some(map) = obj(value) else {
        return Err(bad(
            "policy.limits.task_budget must be an object / policy.limits.task_budget 必須是物件",
            "task_budget_invalid",
            &[],
        ));
    };
    if let Some(key) = unknown(map, &KEYS) {
        let message = format!(
            "policy.limits.task_budget.{key} is not a known setting / policy.limits.task_budget.{key} 不是已知的設定"
        );
        return Err(bad(&message, "task_budget_invalid", &[("key", key)]));
    }
    for key in KEYS {
        let valid = map.get(key).is_none_or(|v| int(v).is_some_and(|n| n >= 0));
        if !valid {
            let message = format!(
                "policy.limits.task_budget.{key} must be a non-negative whole number / policy.limits.task_budget.{key} 必須是非負整數"
            );
            return Err(bad(&message, "task_budget_invalid", &[("key", key)]));
        }
    }
    Ok(value.clone())
}
