use super::*;

pub(super) fn decode_status(value: &JsonValue) -> Option<AgentStatus> {
    let text = match value {
        JsonValue::String(text) => text.as_str(),
        _ => return None,
    };
    match text {
        "IDLE" => Some(AgentStatus::Idle),
        "BUSY" => Some(AgentStatus::Busy),
        "RETIRED" => Some(AgentStatus::Retired),
        _ => None,
    }
}

pub(super) fn status_text(status: &AgentStatus) -> String {
    match status {
        AgentStatus::Idle => "IDLE".to_string(),
        AgentStatus::Busy => "BUSY".to_string(),
        AgentStatus::Retired => "RETIRED".to_string(),
    }
}

pub(super) fn decode_role(value: &JsonValue) -> Option<AgentRole> {
    let text = match value {
        JsonValue::String(text) => text.as_str(),
        _ => return None,
    };
    if text.eq_ignore_ascii_case("leader") {
        Some(AgentRole::Leader)
    } else if text.eq_ignore_ascii_case("worker") || text.eq_ignore_ascii_case("engineer") {
        Some(AgentRole::Worker)
    } else if text.eq_ignore_ascii_case("reviewer") {
        Some(AgentRole::Reviewer)
    } else if text.eq_ignore_ascii_case("researcher") {
        Some(AgentRole::Researcher)
    } else if text.eq_ignore_ascii_case("dispatcher") {
        Some(AgentRole::Dispatcher)
    } else if text.eq_ignore_ascii_case("integrator") {
        Some(AgentRole::Integrator)
    } else {
        None
    }
}

pub(super) fn decode_model_source(value: &JsonValue) -> Option<ModelSelectionSource> {
    let text = match value {
        JsonValue::String(text) => text.as_str(),
        _ => return None,
    };
    match text {
        "route" => Some(ModelSelectionSource::Route),
        "cell" => Some(ModelSelectionSource::Cell),
        "explicit" => Some(ModelSelectionSource::Explicit),
        _ => None,
    }
}

pub(super) fn service_unavailable() -> WeftonError {
    coded_error(
        ErrorCode::Unsupported,
        "service dependency unavailable".to_string(),
        None,
        &[],
    )
}

#[cfg(test)]
mod role_tests {
    use super::*;

    #[test]
    fn role_wire_values_decode() {
        for (wire, role) in [
            ("worker", AgentRole::Worker),
            ("engineer", AgentRole::Worker),
            ("researcher", AgentRole::Researcher),
            ("dispatcher", AgentRole::Dispatcher),
            ("integrator", AgentRole::Integrator),
        ] {
            assert_eq!(decode_role(&JsonValue::String(wire.into())), Some(role));
        }
        assert_eq!(decode_role(&JsonValue::String("Engineer ".into())), None);
    }
}
