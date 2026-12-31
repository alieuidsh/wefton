#[derive(Clone)]
pub struct GateOverrideRecorder {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
}

pub fn gate_override_recorder(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
) -> crate::gate_override::GateOverrideRecorder {
    GateOverrideRecorder { _state, _held }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedOverride {
    pub principal: String,
    pub rationale: String,
    pub check_id: String,
    pub audit_seq: u64,
}

pub fn evaluate_with_override(
    _recorder: &crate::gate_override::GateOverrideRecorder,
    _project_id: &str,
    _verdicts: &[wefton_policy_rules::gates::GateVerdict],
    _gate_override: Option<&wefton_policy_rules::gates::GateOverride>,
) -> Result<wefton_policy_rules::gates::GateEvaluation, wefton_foundation::core_error::WeftonError>
{
    use wefton_foundation::core_error::{ErrorCode, wefton_error};
    use wefton_policy_rules::gates::GateSeverity;

    let evaluation = wefton_policy_rules::gates::evaluate_gates(_verdicts, _gate_override)
        .map_err(|error| {
            wefton_error(error.code, &error.message, &error.details, &_recorder._held)
        })?;
    if evaluation.overridden {
        let matching = _gate_override.and_then(|evidence| {
            _verdicts
                .iter()
                .find(|v| {
                    v.failed
                        && v.severity == GateSeverity::Overridable
                        && v.check_id == evidence.check_id
                })
                .map(|verdict| (verdict, evidence))
        });
        let (verdict, evidence) = matching.ok_or_else(|| {
            wefton_error(
                ErrorCode::Forbidden,
                "override does not match a failed overridable gate",
                &std::collections::BTreeMap::new(),
                &_recorder._held,
            )
        })?;
        record_override(_recorder, _project_id, verdict, evidence)?;
    }
    Ok(evaluation)
}

pub fn record_override(
    _recorder: &crate::gate_override::GateOverrideRecorder,
    _project_id: &str,
    _verdict: &wefton_policy_rules::gates::GateVerdict,
    _gate_override: &wefton_policy_rules::gates::GateOverride,
) -> Result<crate::gate_override::RecordedOverride, wefton_foundation::core_error::WeftonError> {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, wefton_error};
    use wefton_policy_rules::gates::GateSeverity;
    use wefton_state_ports::audit::sanitize_audit_event;

    if _verdict.failed && _verdict.severity == GateSeverity::Blocking {
        let details = BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("gate_blocked".to_string()),
        )]);
        return Err(wefton_error(
            ErrorCode::Forbidden,
            &format!("{}: {}", _verdict.check_id, _verdict.reason),
            &details,
            &_recorder._held,
        ));
    }
    if !_verdict.failed
        || _verdict.severity != GateSeverity::Overridable
        || _verdict.check_id != _gate_override.check_id
    {
        return Err(wefton_error(
            ErrorCode::Forbidden,
            "override does not match a failed overridable gate",
            &BTreeMap::new(),
            &_recorder._held,
        ));
    }
    let data = JsonValue::Object(BTreeMap::from([
        (
            "principal".to_string(),
            JsonValue::String(_gate_override.principal.clone()),
        ),
        (
            "rationale".to_string(),
            JsonValue::String(_gate_override.rationale.clone()),
        ),
        (
            "checkId".to_string(),
            JsonValue::String(_gate_override.check_id.clone()),
        ),
    ]));
    let event = sanitize_audit_event(
        &_gate_override.principal,
        "gate.override",
        &JsonValue::String(format!("project:{_project_id}")),
        &JsonValue::Null,
        &data,
        &_recorder._held,
    )?;
    let record = _recorder
        ._state
        .audit()
        .append(&event, &mut |_| {})
        .map_err(|error| {
            wefton_error(error.code, &error.message, &error.details, &_recorder._held)
        })?;
    Ok(RecordedOverride {
        principal: _gate_override.principal.clone(),
        rationale: _gate_override.rationale.clone(),
        check_id: _gate_override.check_id.clone(),
        audit_seq: record.seq,
    })
}

pub fn override_warning_line(_recorded: &crate::gate_override::RecordedOverride) -> String {
    format!(
        "warning OVERRIDDEN ({}): {} recorded as audit seq {}",
        _recorded.check_id, _recorded.rationale, _recorded.audit_seq
    )
}
