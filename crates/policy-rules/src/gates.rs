#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateSeverity {
    Blocking,
    Overridable,
    Advisory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateVerdict {
    pub check_id: String,
    pub severity: crate::gates::GateSeverity,
    pub failed: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateOverride {
    pub principal: String,
    pub rationale: String,
    pub check_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateEvaluation {
    pub blocked: bool,
    pub overridden: bool,
    pub warnings: Vec<String>,
}

pub fn evaluate_gate(
    verdict: &crate::gates::GateVerdict,
    gate_override: Option<&crate::gates::GateOverride>,
) -> Result<crate::gates::GateEvaluation, wefton_foundation::core_error::WeftonError> {
    if gate_override.is_some() && failed_blocking(verdict) {
        return Err(override_on_blocking(verdict));
    }
    Ok(judge(verdict, gate_override))
}

pub fn evaluate_gates(
    verdicts: &[crate::gates::GateVerdict],
    gate_override: Option<&crate::gates::GateOverride>,
) -> Result<crate::gates::GateEvaluation, wefton_foundation::core_error::WeftonError> {
    let blocking = verdicts.iter().find(|v| failed_blocking(v));
    if let (Some(_), Some(verdict)) = (gate_override, blocking) {
        return Err(override_on_blocking(verdict));
    }
    let mut total = GateEvaluation {
        blocked: false,
        overridden: false,
        warnings: Vec::new(),
    };
    for verdict in verdicts {
        let one = judge(verdict, gate_override);
        total.blocked |= one.blocked;
        total.overridden |= one.overridden;
        total.warnings.extend(one.warnings);
    }
    Ok(total)
}

pub fn gate_override_permitted(severity: crate::gates::GateSeverity, human_only: bool) -> bool {
    matches!(severity, GateSeverity::Overridable) && !human_only
}

fn failed_blocking(verdict: &GateVerdict) -> bool {
    verdict.failed && matches!(verdict.severity, GateSeverity::Blocking)
}

fn override_on_blocking(verdict: &GateVerdict) -> wefton_foundation::core_error::WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "check".to_string(),
        wefton_foundation::core_error::JsonValue::String(verdict.check_id.clone()),
    );
    wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "a blocking gate failed; no override is accepted",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn judge(verdict: &GateVerdict, gate_override: Option<&GateOverride>) -> GateEvaluation {
    let mut out = GateEvaluation {
        blocked: false,
        overridden: false,
        warnings: Vec::new(),
    };
    if !verdict.failed {
        return out;
    }
    match verdict.severity {
        GateSeverity::Blocking => out.blocked = true,
        GateSeverity::Overridable => {
            let covered = gate_override
                .is_some_and(|o| o.check_id == verdict.check_id && !o.rationale.trim().is_empty());
            out.blocked = !covered;
            out.overridden = covered;
        }
        GateSeverity::Advisory => out
            .warnings
            .push(format!("{}: {}", verdict.check_id, verdict.reason)),
    }
    out
}
