use super::*;
use std::cell::Cell;
use wefton_feature_ports::usage::TurnReservationRequest;

#[test]
fn refunds_only_exact_evidence_for_the_admitted_attempt() {
    let reservation = TurnReservationRequest {
        project_id: "p1".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt: 3,
        now: std::time::UNIX_EPOCH + std::time::Duration::from_secs(42),
    };
    let mut error = WeftonError {
        code: ErrorCode::IoError,
        message: "dispatch failed".into(),
        details: BTreeMap::new(),
    };
    let calls = Cell::new(0);
    let refund = |key: &TurnReservationRequest, id: &str| {
        assert_eq!(key, &reservation);
        assert_eq!(id, "reservation-1");
        calls.set(calls.get() + 1);
        Ok(calls.get() == 1)
    };
    for state in [
        None,
        Some(JsonValue::Null),
        Some(JsonValue::String("Not_Sent".into())),
        Some(JsonValue::Bool(true)),
    ] {
        error.details.remove("send_state");
        if let Some(state) = state {
            error.details.insert("send_state".into(), state);
        }
        assert_eq!(
            refund_proven_not_sent("turn-1", &reservation, "reservation-1", &error, refund),
            Ok(false)
        );
    }
    error
        .details
        .insert("send_state".into(), JsonValue::String("not_sent".into()));
    error
        .details
        .insert("attempt".into(), JsonValue::String("other-turn".into()));
    assert_eq!(
        refund_proven_not_sent("turn-1", &reservation, "reservation-1", &error, refund),
        Ok(false)
    );
    error.details.insert("attempt".into(), JsonValue::Null);
    assert_eq!(
        refund_proven_not_sent("turn-1", &reservation, "reservation-1", &error, refund),
        Ok(false)
    );
    assert_eq!(calls.get(), 0);
    error
        .details
        .insert("attempt".into(), JsonValue::String("turn-1".into()));
    assert_eq!(
        refund_proven_not_sent("turn-1", &reservation, "reservation-1", &error, refund),
        Ok(true)
    );
    assert_eq!(
        refund_proven_not_sent("turn-1", &reservation, "reservation-1", &error, refund),
        Ok(false)
    );
    assert_eq!(calls.get(), 2);
    error.details.remove("attempt");
    assert_eq!(
        refund_proven_not_sent("turn-1", &reservation, "reservation-1", &error, refund),
        Ok(false)
    );
    assert_eq!(calls.get(), 3);
}
