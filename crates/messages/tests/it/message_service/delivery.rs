use super::{ErrorCode, JsonValue, MessageService, fixtures};

fn p33_message(state: &dyn wefton_state_ports::store::StatePorts, id: &str, status: &str) {
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::store::InsertRecord;
    let s = |v: &str| JsonValue::String(v.into());
    let fields = [
        ("schema_version", s("1.0")),
        ("message_id", s(id)),
        ("project_id", s(fixtures::PROJECT)),
        ("from", s(fixtures::LEAD_ID)),
        ("to", s(fixtures::WORKER_ID)),
        ("type", s("QUESTION")),
        ("idempotency_key", s(id)),
        ("priority", s("normal")),
        ("delivery_state", s(status)),
        ("body", JsonValue::Object(Default::default())),
        ("response_required", JsonValue::Bool(true)),
        ("seq", JsonValue::Number(JsonNumber::Unsigned(1))),
        ("queued_at", s("2026-01-01T00:00:00.000Z")),
        ("failed_at", s("2026-01-01T00:01:00.000Z")),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v))
    .collect();
    state
        .store()
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

fn p33_withdraw(status: &str, actor: &str) {
    let fx = fixtures::fx();
    let state = fixtures::state(&fx);
    let id = "p33-withdraw";
    p33_message(state.as_ref(), id, status);
    let facade = fixtures::facade(&fx);
    assert_eq!(
        facade
            .withdraw_message(id, fixtures::WORKER, "reason")
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let JsonValue::Object(result) = facade.withdraw_message(id, actor, "reason").unwrap() else {
        panic!("expected message");
    };
    let row = state.store().get("messages", id).unwrap().unwrap();
    for fields in [&result, &row.fields] {
        assert_eq!(
            fields.get("delivery_state"),
            Some(&JsonValue::String("WITHDRAWN".into()))
        );
    }
    assert!(row.fields.contains_key("withdrawn_at"));
    assert_eq!(
        row.fields.get("outcome"),
        Some(&JsonValue::String("withdrawn".into()))
    );
    let error = facade.withdraw_message(id, actor, "reason").unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("not_withdrawable".into()))
    );
    assert_eq!(fixtures::p33_actions(&fx), ["message.withdrawn"]);
}

#[test]
fn p33_withdraw_queued() {
    p33_withdraw("QUEUED", fixtures::LEAD);
}

#[test]
fn p33_withdraw_routed() {
    p33_withdraw("ROUTED", fixtures::HUMAN);
}

#[test]
fn o02_release_route_requeues_only_routed_messages() {
    let fx = fixtures::fx();
    let state = fixtures::state(&fx);
    let facade = fixtures::facade(&fx);
    p33_message(state.as_ref(), "o02-routed", "ROUTED");
    facade.release_route("o02-routed", fixtures::HUMAN).unwrap();
    let row = state
        .store()
        .get("messages", "o02-routed")
        .unwrap()
        .unwrap();
    assert_eq!(
        row.fields.get("delivery_state"),
        Some(&JsonValue::String("QUEUED".into()))
    );
    assert!(!row.fields.contains_key("routed_at"));
    for status in ["QUEUED", "INJECTED", "FAILED"] {
        let id = format!("o02-{status}");
        p33_message(state.as_ref(), &id, status);
        let error = facade.release_route(&id, fixtures::HUMAN).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("message_not_routed".into())),
            "{status}"
        );
        let row = state.store().get("messages", &id).unwrap().unwrap();
        assert_eq!(
            row.fields.get("delivery_state"),
            Some(&JsonValue::String(status.into()))
        );
    }
}

#[test]
fn p33_retry_failed() {
    use wefton_messages::msg_failures::{
        message_failures, message_failures_store, record_message_failure,
    };

    let fx = fixtures::fx_with_failure_files();
    let state = fixtures::state(&fx);
    let id = "p33-retry";
    p33_message(state.as_ref(), id, "FAILED");
    let failures = message_failures_store(state.clone(), fx.clock.clone());
    assert_eq!(record_message_failure(&failures, id, "failure").unwrap(), 1);
    let facade = fixtures::facade(&fx);
    let JsonValue::Object(record) = facade.retry_message(id, fixtures::LEAD).unwrap() else {
        panic!("expected message");
    };
    assert_eq!(
        record.get("delivery_state"),
        Some(&JsonValue::String("QUEUED".into()))
    );
    assert_eq!(
        record.get("outcome"),
        Some(&JsonValue::String("retried".into()))
    );
    let row = state.store().get("messages", id).unwrap().unwrap();
    assert_eq!(
        row.fields.get("failed_at"),
        Some(&JsonValue::String("2026-01-01T00:01:00.000Z".into()))
    );
    assert_eq!(message_failures(&failures, id).unwrap().count, 0);
    let error = facade.retry_message(id, fixtures::LEAD).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("not_retryable".into()))
    );
    assert_eq!(fixtures::p33_actions(&fx), ["message.retried"]);
}

#[test]
fn p33_retry_delivered_message_is_rejected() {
    let fx = fixtures::fx();
    let state = fixtures::state(&fx);
    let id = "p33-delivered";
    p33_message(state.as_ref(), id, "ACKNOWLEDGED");
    let facade = fixtures::facade(&fx);
    let error = facade.retry_message(id, fixtures::LEAD).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("not_retryable".into()))
    );
    let row = state.store().get("messages", id).unwrap().unwrap();
    assert_eq!(
        row.fields.get("delivery_state"),
        Some(&JsonValue::String("ACKNOWLEDGED".into()))
    );
    assert!(fixtures::p33_actions(&fx).is_empty());
}

#[test]
fn p33_withdraw_commit_refusal_preserves_message() {
    let fx = fixtures::fx();
    let state = fixtures::state(&fx);
    let id = "p33-refused";
    p33_message(state.as_ref(), id, "QUEUED");
    let before = fixtures::snapshot(&fx);
    fixtures::delivery_fault(&fx, fixtures::DeliveryFault::Commit);
    let error = fixtures::facade(&fx)
        .withdraw_message(id, fixtures::LEAD, "reason")
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(fixtures::snapshot(&fx), before);
    assert!(fixtures::p33_actions(&fx).is_empty());
}

#[test]
fn p33_retry_read_failure_leaves_failed_message() {
    use wefton_messages::tasks_messages::recovery_settlement::{
        production_settlement, retry_message,
    };

    let fx = fixtures::fx();
    let state = fixtures::state(&fx);
    let id = "p33-retry-read-error";
    p33_message(state.as_ref(), id, "FAILED");
    let before = fixtures::snapshot(&fx);
    let owner = production_settlement(state, fx.clock.clone());
    let error = retry_message(&owner, id, fixtures::LEAD).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "bound data root identity is unavailable");
    assert_eq!(fixtures::snapshot(&fx), before);
    assert!(fixtures::p33_actions(&fx).is_empty());
}

#[test]
fn p33_blocked_flag_tracks_assignee_and_creator() {
    use wefton_messages::task_lifecycle::set_task_blocked;

    let fx = fixtures::fx();
    let id = "p33-block";
    fixtures::raw_task(&fx, id, "ASSIGNED", Some(fixtures::WORKER_ID), &[]);
    assert_eq!(
        set_task_blocked(&fx.tasks, id, fixtures::LEAD, true)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert!(
        set_task_blocked(&fx.tasks, id, fixtures::WORKER, true)
            .unwrap()
            .blocked
    );
    assert!(
        !set_task_blocked(&fx.tasks, id, fixtures::HUMAN, false)
            .unwrap()
            .blocked
    );
}

#[test]
fn p33_delegate_preserves_or_resets_rework() {
    use wefton_foundation::core_error::JsonNumber;

    let fx = fixtures::fx();
    let state = fixtures::state(&fx);
    let id = "p33-delegate";
    fixtures::raw_task(&fx, id, "ASSIGNED", Some(fixtures::WORKER_ID), &[]);
    let round = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    state
        .store()
        .update("tasks", id, None, &mut |row| {
            row.fields.insert("reworkRound".into(), round(2));
            row.fields
                .insert("reworkLimitReached".into(), JsonValue::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let facade = fixtures::facade(&fx);
    for (agent, expected, limited) in [
        (fixtures::WORKER_ID, 2, true),
        (fixtures::WORKER2_ID, 0, false),
    ] {
        facade.delegate_task(id, fixtures::HUMAN, agent).unwrap();
        let row = state.store().get("tasks", id).unwrap().unwrap();
        assert_eq!(
            row.fields.get("assignee"),
            Some(&JsonValue::String(agent.into()))
        );
        assert_eq!(row.fields.get("reworkRound"), Some(&round(expected)));
        assert_eq!(
            row.fields.get("reworkLimitReached"),
            Some(&JsonValue::Bool(limited))
        );
    }
}

#[test]
fn p33_withdraw_port_refusals_leave_state_unchanged() {
    for (fault, message, reason) in [
        (fixtures::DeliveryFault::Read, "message read failed", None),
        (
            fixtures::DeliveryFault::LockTimeout,
            "advisory lock failed",
            Some("lock_timeout"),
        ),
        (
            fixtures::DeliveryFault::HolderGone,
            "advisory lock failed",
            Some("lock_ownership_lost"),
        ),
    ] {
        let fx = fixtures::fx();
        let state = fixtures::state(&fx);
        let id = "p33-port-refusal";
        p33_message(state.as_ref(), id, "QUEUED");
        let before = fixtures::snapshot(&fx);
        fixtures::delivery_fault(&fx, fault);
        let error = fixtures::facade(&fx)
            .withdraw_message(id, fixtures::LEAD, "reason")
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.message, message);
        assert_eq!(
            error.details.get("reason").cloned(),
            reason.map(|value| JsonValue::String(value.into()))
        );
        assert_eq!(fixtures::snapshot(&fx), before);
        assert!(fixtures::p33_actions(&fx).is_empty());
    }
}
