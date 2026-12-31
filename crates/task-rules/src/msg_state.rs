use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_contracts::proto_vocab::{DeliveryState as State, DeliveryTransition};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};

/// The first recovered attempt that may have had effects for this message.
pub const MAY_HAVE_SENT: &str = "route_may_have_sent";

fn wire(state: &State) -> &'static str {
    match state {
        State::Queued => "QUEUED",
        State::Routed => "ROUTED",
        State::Injected => "INJECTED",
        State::Acknowledged => "ACKNOWLEDGED",
        State::Failed => "FAILED",
        State::Expired => "EXPIRED",
        State::Withdrawn => "WITHDRAWN",
    }
}

fn edges() -> Vec<(State, State)> {
    use State::*;
    vec![
        (Queued, Routed),
        (Queued, Failed),
        (Queued, Expired),
        (Queued, Withdrawn),
        (Routed, Injected),
        (Routed, Failed),
        (Routed, Expired),
        (Routed, Withdrawn),
        (Injected, Acknowledged),
        (Injected, Failed),
        (Injected, Queued),
    ]
}

fn error(code: ErrorCode, message: &str, reason: Option<&str>) -> WeftonError {
    let mut details = BTreeMap::new();
    if let Some(reason) = reason {
        details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    }
    wefton_error(
        code,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn timestamp(now: SystemTime) -> String {
    let millis = match now.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis() as i128,
        Err(error) => {
            -(error.duration().as_millis() as i128)
                - i128::from(error.duration().subsec_nanos() % 1_000_000 != 0)
        }
    };
    let days = millis.div_euclid(86_400_000);
    let day_ms = millis.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i128::from(month <= 2);
    let year_text = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+07}")
    };
    format!(
        "{year_text}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        day_ms / 3_600_000,
        day_ms / 60_000 % 60,
        day_ms / 1_000 % 60,
        day_ms % 1_000,
    )
}

pub fn can_transition_delivery(
    _from: wefton_contracts::proto_vocab::DeliveryState,
    _to: wefton_contracts::proto_vocab::DeliveryState,
) -> bool {
    edges()
        .iter()
        .any(|(from, to)| *from == _from && *to == _to)
}

pub fn delivery_transitions() -> Vec<wefton_contracts::proto_vocab::DeliveryTransition> {
    edges()
        .into_iter()
        .map(|(from, to)| DeliveryTransition { from, to })
        .collect()
}

pub fn transition_delivery(
    _message: &wefton_foundation::core_error::JsonValue,
    _to: wefton_contracts::proto_vocab::DeliveryState,
    _outcome: Option<&str>,
    _now: std::time::SystemTime,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let JsonValue::Object(object) = _message else {
        return Err(error(
            ErrorCode::InvalidInput,
            "message must be an object",
            None,
        ));
    };
    let from = object.get("delivery_state");
    let valid = edges().iter().any(|(source, target)| {
        from == Some(&JsonValue::String(wire(source).to_string())) && *target == _to
    });
    if !valid {
        return Err(error(
            ErrorCode::InvalidTransition,
            "illegal delivery transition",
            None,
        ));
    }
    let mut next = object.clone();
    next.insert(
        "delivery_state".to_string(),
        JsonValue::String(wire(&_to).to_string()),
    );
    let field = match _to {
        State::Queued => "queued_at",
        State::Routed => "routed_at",
        State::Injected => "injected_at",
        State::Acknowledged => "acknowledged_at",
        State::Failed => "failed_at",
        State::Expired => "expired_at",
        State::Withdrawn => "withdrawn_at",
    };
    next.insert(field.to_string(), JsonValue::String(timestamp(_now)));
    if matches!(
        _to,
        State::Acknowledged | State::Failed | State::Expired | State::Withdrawn
    ) {
        next.remove(MAY_HAVE_SENT);
    }
    if let Some(outcome) = _outcome {
        next.insert(
            "outcome".to_string(),
            JsonValue::String(outcome.to_string()),
        );
    }
    Ok(JsonValue::Object(next))
}

pub fn assert_delivery_transition(
    _from: wefton_contracts::proto_vocab::DeliveryState,
    _to: wefton_contracts::proto_vocab::DeliveryState,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if can_transition_delivery(_from, _to) {
        Ok(())
    } else {
        Err(error(
            ErrorCode::InvalidTransition,
            "illegal delivery transition",
            None,
        ))
    }
}

pub fn is_terminal_delivery(_state: wefton_contracts::proto_vocab::DeliveryState) -> bool {
    matches!(
        _state,
        State::Acknowledged | State::Failed | State::Expired | State::Withdrawn
    )
}

pub fn is_withdrawable(
    _state: wefton_contracts::proto_vocab::DeliveryState,
) -> Result<bool, WeftonError> {
    Ok(matches!(_state, State::Queued | State::Routed))
}

pub fn advance_delivery(
    _current: wefton_contracts::proto_vocab::DeliveryState,
    _target: wefton_contracts::proto_vocab::DeliveryState,
    _actor: &str,
    _recipient: &str,
    _outcome: Option<&str>,
) -> Result<wefton_contracts::proto_vocab::DeliveryState, wefton_foundation::core_error::WeftonError>
{
    if _actor.trim().is_empty() {
        return Err(error(ErrorCode::InvalidInput, "actor is required", None));
    }
    if _recipient.trim().is_empty() {
        return Err(error(
            ErrorCode::InvalidInput,
            "recipient is required",
            None,
        ));
    }
    if matches!(_target, State::Failed | State::Expired)
        && _outcome.is_none_or(|outcome| outcome.trim().is_empty())
    {
        return Err(error(ErrorCode::InvalidInput, "outcome is required", None));
    }
    if _target == State::Withdrawn {
        return Err(error(
            ErrorCode::Forbidden,
            "use withdraw",
            Some("use_withdraw"),
        ));
    }
    let human = _actor
        .strip_prefix("human:")
        .is_some_and(|name| !name.trim().is_empty());
    if !human && _actor != format!("agent:{_recipient}") {
        return Err(error(
            ErrorCode::Forbidden,
            "only the recipient or a human may advance",
            None,
        ));
    }
    assert_delivery_transition(_current, _target.clone())?;
    Ok(_target)
}

pub fn withdraw_delivery(
    _current: wefton_contracts::proto_vocab::DeliveryState,
    _actor: &str,
    _sender: &str,
) -> Result<wefton_contracts::proto_vocab::DeliveryState, wefton_foundation::core_error::WeftonError>
{
    validate_sender(_actor, _sender)?;
    if !is_withdrawable(_current)? {
        return Err(error(
            ErrorCode::InvalidTransition,
            "message is not withdrawable",
            Some("not_withdrawable"),
        ));
    }
    Ok(State::Withdrawn)
}

pub fn retry_delivery(
    _current: wefton_contracts::proto_vocab::DeliveryState,
    _actor: &str,
    _sender: &str,
) -> Result<wefton_contracts::proto_vocab::DeliveryState, wefton_foundation::core_error::WeftonError>
{
    validate_sender(_actor, _sender)?;
    if _current != State::Failed {
        return Err(error(
            ErrorCode::InvalidTransition,
            "message is not retryable",
            Some("not_retryable"),
        ));
    }
    Ok(State::Queued)
}

#[allow(missing_docs)]
pub fn retry_fields(fields: &mut BTreeMap<String, JsonValue>, now: SystemTime) {
    fields.insert(
        "delivery_state".into(),
        JsonValue::String(wire(&State::Queued).into()),
    );
    fields.insert("queued_at".into(), JsonValue::String(timestamp(now)));
    fields.insert("outcome".into(), JsonValue::String("retried".into()));
}

fn validate_sender(actor: &str, sender: &str) -> Result<(), WeftonError> {
    if actor.trim().is_empty() || sender.trim().is_empty() {
        return Err(error(
            ErrorCode::InvalidInput,
            "actor and sender are required",
            None,
        ));
    }
    let human = actor
        .strip_prefix("human:")
        .is_some_and(|name| !name.trim().is_empty());
    if !human && actor != format!("agent:{sender}") {
        return Err(error(
            ErrorCode::Forbidden,
            "only the sender or a human may act",
            Some("not_sender"),
        ));
    }
    Ok(())
}
