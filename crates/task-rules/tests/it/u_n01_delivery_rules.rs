use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::proto_vocab::DeliveryState as S;
use wefton_foundation::core_error::{ErrorCode, JsonValue as J, WeftonError};
use wefton_task_rules::msg_state::*;

fn message(state: &str) -> J {
    J::Object(BTreeMap::from([
        ("delivery_state".into(), J::String(state.into())),
        ("id".into(), J::String("msg-test".into())),
        (
            "body".into(),
            J::Object(BTreeMap::from([("text".into(), J::String("test".into()))])),
        ),
    ]))
}

fn routed() -> J {
    let mut fields = match message("QUEUED") {
        J::Object(fields) => fields,
        _ => unreachable!(),
    };
    fields.insert("delivery_state".into(), J::String("ROUTED".into()));
    fields.insert(
        "routed_at".into(),
        J::String("1970-01-01T00:00:00.000Z".into()),
    );
    J::Object(fields)
}

fn failure<T>(result: Result<T, WeftonError>, code: ErrorCode, reason: Option<&str>) {
    match result {
        Err(error) => {
            assert!(error.code == code, "error code");
            assert!(
                error.details.get("reason") == reason.map(|s| J::String(s.into())).as_ref(),
                "reason"
            );
        }
        Ok(_) => panic!("expected refusal"),
    }
}

#[test]
fn d_relation() {
    let states = [
        S::Queued,
        S::Routed,
        S::Injected,
        S::Acknowledged,
        S::Failed,
        S::Expired,
        S::Withdrawn,
    ];
    let expected = [
        (S::Queued, S::Routed),
        (S::Queued, S::Failed),
        (S::Queued, S::Expired),
        (S::Queued, S::Withdrawn),
        (S::Routed, S::Injected),
        (S::Routed, S::Failed),
        (S::Routed, S::Expired),
        (S::Routed, S::Withdrawn),
        (S::Injected, S::Acknowledged),
        (S::Injected, S::Failed),
        (S::Injected, S::Queued),
    ];
    let actual = delivery_transitions();
    assert!(actual.len() == 11, "edge count");
    for (edge, (from, to)) in actual.iter().zip(expected.iter()) {
        assert!(edge.from == *from && edge.to == *to, "ordered edge");
    }
    assert!(states.len() == 7 && expected.len() == 11, "table lengths");
    for from in &states {
        for to in &states {
            let want = expected.iter().any(|(a, b)| a == from && b == to);
            assert!(
                can_transition_delivery(from.clone(), to.clone()) == want,
                "relation"
            );
        }
    }
}

#[test]
fn d_assert() {
    assert!(
        assert_delivery_transition(S::Queued, S::Routed) == Ok(()),
        "legal edge"
    );
    failure(
        assert_delivery_transition(S::Queued, S::Acknowledged),
        ErrorCode::InvalidTransition,
        None,
    );
}

#[test]
fn d_pure_stamp() {
    let input = message("QUEUED");
    let before = input.clone();
    let mut expected = match before.clone() {
        J::Object(v) => v,
        _ => unreachable!(),
    };
    expected.insert("delivery_state".into(), J::String("ROUTED".into()));
    expected.insert(
        "routed_at".into(),
        J::String("1970-01-01T00:00:00.000Z".into()),
    );
    assert!(
        transition_delivery(&input, S::Routed, None, UNIX_EPOCH) == Ok(J::Object(expected)),
        "epoch clone"
    );
    assert!(input == before, "input unchanged");
    let mut negative = match input.clone() {
        J::Object(v) => v,
        _ => unreachable!(),
    };
    negative.insert("delivery_state".into(), J::String("ROUTED".into()));
    negative.insert(
        "routed_at".into(),
        J::String("1969-12-31T23:59:59.999Z".into()),
    );
    assert!(
        transition_delivery(
            &input,
            S::Routed,
            None,
            UNIX_EPOCH - Duration::from_millis(1)
        ) == Ok(J::Object(negative.clone())),
        "pre-epoch timestamp"
    );
    negative.insert(
        "routed_at".into(),
        J::String("1969-12-31T23:59:59.998Z".into()),
    );
    assert!(
        transition_delivery(
            &input,
            S::Routed,
            None,
            UNIX_EPOCH - Duration::from_micros(1500),
        ) == Ok(J::Object(negative)),
        "negative fractional millisecond floors"
    );
    let mut expected = match before {
        J::Object(v) => v,
        _ => unreachable!(),
    };
    expected.insert("delivery_state".into(), J::String("ROUTED".into()));
    expected.insert(
        "routed_at".into(),
        J::String("2023-11-14T22:13:20.123Z".into()),
    );
    assert!(
        transition_delivery(
            &input,
            S::Routed,
            None,
            UNIX_EPOCH + Duration::from_millis(1_700_000_000_123)
        ) == Ok(J::Object(expected)),
        "millisecond timestamp"
    );
    let mut extended = match input.clone() {
        J::Object(v) => v,
        _ => unreachable!(),
    };
    extended.insert("delivery_state".into(), J::String("ROUTED".into()));
    extended.insert(
        "routed_at".into(),
        J::String("+010000-01-01T00:00:00.000Z".into()),
    );
    assert!(
        transition_delivery(
            &input,
            S::Routed,
            None,
            UNIX_EPOCH + Duration::from_secs(253_402_300_800),
        ) == Ok(J::Object(extended)),
        "extended year timestamp"
    );
    let cases = [
        ("QUEUED", S::Failed, "FAILED", "failed_at"),
        ("QUEUED", S::Expired, "EXPIRED", "expired_at"),
        ("QUEUED", S::Withdrawn, "WITHDRAWN", "withdrawn_at"),
        ("ROUTED", S::Injected, "INJECTED", "injected_at"),
        (
            "INJECTED",
            S::Acknowledged,
            "ACKNOWLEDGED",
            "acknowledged_at",
        ),
    ];
    assert!(cases.len() == 5, "timestamp cases");
    for (from, target, to, field) in cases {
        let mut expected = match message(from) {
            J::Object(fields) => fields,
            _ => unreachable!(),
        };
        expected.insert("delivery_state".into(), J::String(to.into()));
        expected.insert(field.into(), J::String("1970-01-01T00:00:00.000Z".into()));
        assert!(
            transition_delivery(&message(from), target, None, UNIX_EPOCH)
                == Ok(J::Object(expected)),
            "stage timestamp"
        );
    }
}

#[test]
fn d_invalid_object() {
    assert!(
        transition_delivery(&message("QUEUED"), S::Routed, None, UNIX_EPOCH) == Ok(routed()),
        "control"
    );
    failure(
        transition_delivery(&J::Null, S::Routed, None, UNIX_EPOCH),
        ErrorCode::InvalidInput,
        None,
    );
}

#[test]
fn d_unknown_state() {
    assert!(
        transition_delivery(&message("QUEUED"), S::Routed, None, UNIX_EPOCH) == Ok(routed()),
        "control"
    );
    failure(
        transition_delivery(&message("UNKNOWN"), S::Routed, None, UNIX_EPOCH),
        ErrorCode::InvalidTransition,
        None,
    );
    let mut missing = match message("QUEUED") {
        J::Object(v) => v,
        _ => unreachable!(),
    };
    missing.remove("delivery_state");
    failure(
        transition_delivery(&J::Object(missing), S::Routed, None, UNIX_EPOCH),
        ErrorCode::InvalidTransition,
        None,
    );
}

#[test]
fn d_advance_actor() {
    assert!(
        advance_delivery(
            S::Routed,
            S::Injected,
            "agent:agt-test-a",
            "agt-test-a",
            None
        ) == Ok(S::Injected),
        "recipient"
    );
    failure(
        advance_delivery(
            S::Routed,
            S::Injected,
            "agent:agt-test-b",
            "agt-test-a",
            None,
        ),
        ErrorCode::Forbidden,
        None,
    );
    assert!(
        advance_delivery(S::Routed, S::Injected, "human:test", "agt-test-a", None)
            == Ok(S::Injected),
        "human"
    );
    for actor in ["model:atlas", "model:"] {
        failure(
            advance_delivery(S::Routed, S::Injected, actor, "agt-test-a", None),
            ErrorCode::Forbidden,
            None,
        );
    }
    failure(
        advance_delivery(S::Routed, S::Injected, "human:   ", "agt-test-a", None),
        ErrorCode::Forbidden,
        None,
    );
    failure(
        advance_delivery(S::Routed, S::Injected, "human:", "agt-test-a", None),
        ErrorCode::Forbidden,
        None,
    );
    failure(
        advance_delivery(
            S::Routed,
            S::Acknowledged,
            "agent:agt-test-a",
            "agt-test-a",
            None,
        ),
        ErrorCode::InvalidTransition,
        None,
    );
}

#[test]
fn d_withdraw_model_refused() {
    assert_eq!(
        withdraw_delivery(S::Queued, "human:test", "agt-test-a"),
        Ok(S::Withdrawn)
    );
    failure(
        withdraw_delivery(S::Queued, "model:atlas", "agt-test-a"),
        ErrorCode::Forbidden,
        Some("not_sender"),
    );
    failure(
        withdraw_delivery(S::Queued, "agent:agt-test-b", "agt-test-a"),
        ErrorCode::Forbidden,
        Some("not_sender"),
    );
}

#[test]
fn d_advance_blank_actor() {
    assert!(
        advance_delivery(
            S::Routed,
            S::Injected,
            "agent:agt-test-a",
            "agt-test-a",
            None
        ) == Ok(S::Injected),
        "control"
    );
    failure(
        advance_delivery(S::Routed, S::Injected, "   ", "agt-test-a", None),
        ErrorCode::InvalidInput,
        None,
    );
    failure(
        advance_delivery(S::Routed, S::Injected, "", "agt-test-a", None),
        ErrorCode::InvalidInput,
        None,
    );
}

#[test]
fn d_advance_failed() {
    assert!(
        advance_delivery(
            S::Queued,
            S::Failed,
            "agent:agt-test-a",
            "agt-test-a",
            Some("test_failure")
        ) == Ok(S::Failed),
        "failed control"
    );
    failure(
        advance_delivery(
            S::Queued,
            S::Failed,
            "agent:agt-test-a",
            "agt-test-a",
            Some(""),
        ),
        ErrorCode::InvalidInput,
        None,
    );
    assert!(
        advance_delivery(
            S::Queued,
            S::Expired,
            "agent:agt-test-a",
            "agt-test-a",
            Some("test_failure")
        ) == Ok(S::Expired),
        "expired control"
    );
    failure(
        advance_delivery(
            S::Queued,
            S::Expired,
            "agent:agt-test-a",
            "agt-test-a",
            Some(""),
        ),
        ErrorCode::InvalidInput,
        None,
    );
    failure(
        advance_delivery(
            S::Queued,
            S::Failed,
            "agent:agt-test-a",
            "agt-test-a",
            Some("   "),
        ),
        ErrorCode::InvalidInput,
        None,
    );
    failure(
        advance_delivery(
            S::Queued,
            S::Expired,
            "agent:agt-test-a",
            "agt-test-a",
            Some("   "),
        ),
        ErrorCode::InvalidInput,
        None,
    );
    failure(
        advance_delivery(S::Queued, S::Failed, "agent:agt-test-a", "agt-test-a", None),
        ErrorCode::InvalidInput,
        None,
    );
}

#[test]
fn d_advance_withdraw() {
    assert!(
        advance_delivery(S::Queued, S::Routed, "agent:agt-test-a", "agt-test-a", None)
            == Ok(S::Routed),
        "control"
    );
    failure(
        advance_delivery(
            S::Queued,
            S::Withdrawn,
            "agent:agt-test-a",
            "agt-test-a",
            None,
        ),
        ErrorCode::Forbidden,
        Some("use_withdraw"),
    );
}

#[test]
fn d_terminal() {
    let values = [
        (S::Queued, false),
        (S::Routed, false),
        (S::Injected, false),
        (S::Acknowledged, true),
        (S::Failed, true),
        (S::Expired, true),
        (S::Withdrawn, true),
    ];
    assert!(values.len() == 7, "state count");
    for (state, terminal) in values {
        assert!(
            is_terminal_delivery(state.clone()) == terminal,
            "terminal classification"
        );
        if terminal {
            failure(
                assert_delivery_transition(state, S::Queued),
                ErrorCode::InvalidTransition,
                None,
            );
        }
    }
}

#[test]
fn d_requeue() {
    let mut expected = match message("INJECTED") {
        J::Object(v) => v,
        _ => unreachable!(),
    };
    expected.insert("delivery_state".into(), J::String("QUEUED".into()));
    expected.insert(
        "queued_at".into(),
        J::String("1970-01-01T00:00:00.000Z".into()),
    );
    assert!(
        transition_delivery(&message("INJECTED"), S::Queued, None, UNIX_EPOCH)
            == Ok(J::Object(expected)),
        "requeue"
    );
    failure(
        transition_delivery(&message("INJECTED"), S::Routed, None, UNIX_EPOCH),
        ErrorCode::InvalidTransition,
        None,
    );
}

#[test]
fn d_outcome_optional() {
    let mut input = match message("QUEUED") {
        J::Object(v) => v,
        _ => unreachable!(),
    };
    input.insert("outcome".into(), J::String("old".into()));
    let mut expected = input.clone();
    expected.insert("delivery_state".into(), J::String("ROUTED".into()));
    expected.insert(
        "routed_at".into(),
        J::String("1970-01-01T00:00:00.000Z".into()),
    );
    assert!(
        transition_delivery(&J::Object(input.clone()), S::Routed, None, UNIX_EPOCH)
            == Ok(J::Object(expected.clone())),
        "preserve outcome"
    );
    expected.insert("outcome".into(), J::String("test".into()));
    assert!(
        transition_delivery(&J::Object(input), S::Routed, Some("test"), UNIX_EPOCH)
            == Ok(J::Object(expected)),
        "replace outcome"
    );
}

#[test]
fn d_controls() {
    assert!(
        assert_delivery_transition(S::Queued, S::Routed) == Ok(()),
        "assert control"
    );
    assert!(
        transition_delivery(&message("QUEUED"), S::Routed, None, UNIX_EPOCH) == Ok(routed()),
        "JSON control"
    );
    assert!(
        advance_delivery(
            S::Routed,
            S::Injected,
            "agent:agt-test-a",
            "agt-test-a",
            None
        ) == Ok(S::Injected),
        "actor control"
    );
    assert!(
        advance_delivery(
            S::Queued,
            S::Failed,
            "agent:agt-test-a",
            "agt-test-a",
            Some("test_failure")
        ) == Ok(S::Failed),
        "outcome control"
    );
    assert!(
        advance_delivery(S::Queued, S::Routed, "agent:agt-test-a", "agt-test-a", None)
            == Ok(S::Routed),
        "withdraw control"
    );
    let mut queued = match message("INJECTED") {
        J::Object(v) => v,
        _ => unreachable!(),
    };
    queued.insert("delivery_state".into(), J::String("QUEUED".into()));
    queued.insert(
        "queued_at".into(),
        J::String("1970-01-01T00:00:00.000Z".into()),
    );
    assert!(
        transition_delivery(&message("INJECTED"), S::Queued, None, UNIX_EPOCH)
            == Ok(J::Object(queued)),
        "requeue control"
    );
}
