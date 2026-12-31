use super::*;
use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

fn child_object<'a>(root: &'a JsonValue, key: &str) -> Option<&'a BTreeMap<String, JsonValue>> {
    match root {
        JsonValue::Object(map) => map.get(key).and_then(|v| match v {
            JsonValue::Object(inner) => Some(inner),
            _ => None,
        }),
        _ => None,
    }
}

fn config_from_json(value: &JsonValue) -> Option<BudgetConfig> {
    let map = match value {
        JsonValue::Object(m) => m,
        _ => return None,
    };
    let max_turns = json_u64(map.get("max_turns")?)?;
    let per_agent = map.get("per_agent_max_turns").and_then(json_u64);
    let window = map.get("window_minutes").and_then(json_u64);
    Some(BudgetConfig {
        max_turns,
        per_agent_max_turns: per_agent,
        window_minutes: window,
    })
}

pub(super) fn json_u64(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Signed(n)) if *n >= 0 => Some(*n as u64),
        _ => None,
    }
}

pub(super) fn json_str(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

pub(super) fn budget_limits(
    policy: &wefton_foundation::core_error::JsonValue,
) -> crate::budget::BudgetLimits {
    let source = child_object(policy, "limits")
        .and_then(|l| l.get("budget"))
        .or_else(|| match policy {
            JsonValue::Object(m) => m.get("budget"),
            _ => None,
        });
    let mut runtimes = BTreeMap::new();
    let on_exceed = BudgetOnExceed::Hold;
    let default = source.and_then(|v| match v {
        JsonValue::Object(m) => m.get("default").and_then(config_from_json),
        _ => None,
    });
    if let Some(JsonValue::Object(src)) = source
        && let Some(JsonValue::Object(rt)) = src.get("runtimes")
    {
        for (key, value) in rt {
            if let Some(cfg) = config_from_json(value) {
                runtimes.insert(key.clone(), cfg);
            }
        }
    }
    BudgetLimits {
        runtimes,
        default,
        on_exceed,
    }
}

pub(super) fn budget_config_for(
    limits: &crate::budget::BudgetLimits,
    runtime_plugin_id: &str,
) -> Option<crate::budget::BudgetConfig> {
    if let Some(cfg) = limits.runtimes.get(runtime_plugin_id) {
        return Some(cfg.clone());
    }
    let short = runtime_plugin_id
        .rsplit('.')
        .next()
        .unwrap_or(runtime_plugin_id);
    if let Some(cfg) = limits.runtimes.get(short) {
        return Some(cfg.clone());
    }
    limits.default.clone()
}

pub(super) fn resolve_budget_runtime(
    ledger: &crate::budget::BudgetLedger,
    project_id: &str,
    runtime: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let agents = ledger._agents.roster(project_id)?;
    let ids: Vec<String> = agents
        .iter()
        .map(|a| a.runtime_or_route_id.clone())
        .collect();
    if ids.iter().any(|id| id == runtime) {
        return Ok(runtime.to_string());
    }
    let matches: BTreeSet<String> = ids
        .into_iter()
        .filter(|id| id.rsplit('.').next() == Some(runtime))
        .collect();
    if matches.len() > 1 {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".into(),
            JsonValue::String("budget_runtime_ambiguous".into()),
        );
        details.insert("runtime".into(), JsonValue::String(runtime.into()));
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("runtime name {runtime} is ambiguous in project {project_id}"),
            details,
        });
    }
    Ok(matches
        .into_iter()
        .next()
        .unwrap_or_else(|| runtime.to_string()))
}

pub(super) fn checked_budget_limits(policy: &JsonValue) -> Result<BudgetLimits, WeftonError> {
    const MAX_SAFE: u64 = (1_u64 << 53) - 1;
    fn invalid(field: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Budget policy is invalid".into(),
            details: BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("budget_policy_invalid".into()),
                ),
                ("field".into(), JsonValue::String(field.into())),
            ]),
        }
    }
    fn object<'a>(
        value: &'a JsonValue,
        field: &str,
    ) -> Result<&'a BTreeMap<String, JsonValue>, WeftonError> {
        match value {
            JsonValue::Object(map) => Ok(map),
            _ => Err(invalid(field)),
        }
    }
    fn positive(value: &JsonValue, field: &str) -> Result<u64, WeftonError> {
        let n = match value {
            JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
            JsonValue::Number(JsonNumber::Signed(n)) => u64::try_from(*n).ok(),
            JsonValue::Number(JsonNumber::Float(n))
                if n.is_finite() && n.fract() == 0.0 && *n >= 1.0 && *n <= MAX_SAFE as f64 =>
            {
                Some(*n as u64)
            }
            _ => None,
        };
        n.filter(|n| (1..=MAX_SAFE).contains(n))
            .ok_or_else(|| invalid(field))
    }
    fn entry(value: &JsonValue, base: &str) -> Result<BudgetConfig, WeftonError> {
        let map = object(value, base)?;
        for key in map.keys() {
            if !["max_turns", "per_agent_max_turns", "window_minutes"].contains(&key.as_str()) {
                return Err(invalid(&format!("{base}.{key}")));
            }
        }
        let field = format!("{base}.max_turns");
        let max_turns = positive(map.get("max_turns").ok_or_else(|| invalid(&field))?, &field)?;
        let field = format!("{base}.per_agent_max_turns");
        let per_agent_max_turns = map
            .get("per_agent_max_turns")
            .map(|v| positive(v, &field))
            .transpose()?;
        let field = format!("{base}.window_minutes");
        let window_minutes = match map.get("window_minutes") {
            None | Some(JsonValue::Null) => None,
            Some(v) => Some(positive(v, &field)?),
        };
        Ok(BudgetConfig {
            max_turns,
            per_agent_max_turns,
            window_minutes,
        })
    }
    fn parse_budget(value: &JsonValue, base: &str) -> Result<BudgetLimits, WeftonError> {
        let map = object(value, base)?;
        for key in map.keys() {
            if !["runtimes", "default", "on_exceed"].contains(&key.as_str()) {
                return Err(invalid(&format!("{base}.{key}")));
            }
        }
        if map
            .get("on_exceed")
            .is_some_and(|v| !matches!(v, JsonValue::String(s) if s == "hold"))
        {
            return Err(invalid(&format!("{base}.on_exceed")));
        }
        let default = map
            .get("default")
            .map(|v| entry(v, &format!("{base}.default")))
            .transpose()?;
        let mut runtimes = BTreeMap::new();
        if let Some(value) = map.get("runtimes") {
            let field = format!("{base}.runtimes");
            for (id, value) in object(value, &field)? {
                if !id.split('.').all(|segment| {
                    segment
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphanumeric)
                        && segment
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                }) {
                    return Err(invalid(&format!("{field}.<runtime>")));
                }
                runtimes.insert(id.clone(), entry(value, &format!("{field}.<runtime>"))?);
            }
        }
        Ok(BudgetLimits {
            runtimes,
            default,
            on_exceed: BudgetOnExceed::Hold,
        })
    }
    let root = object(policy, "policy")?;
    let nested = match root.get("limits") {
        None => None,
        Some(value) => object(value, "limits")?.get("budget"),
    };
    let direct = root.get("budget");
    let nested = nested
        .map(|v| parse_budget(v, "limits.budget"))
        .transpose()?;
    let direct = direct.map(|v| parse_budget(v, "budget")).transpose()?;
    match (nested, direct) {
        (Some(a), Some(b)) if a != b => Err(invalid("budget")),
        (Some(a), _) | (_, Some(a)) => Ok(a),
        (None, None) => Ok(BudgetLimits {
            runtimes: BTreeMap::new(),
            default: None,
            on_exceed: BudgetOnExceed::Hold,
        }),
    }
}
