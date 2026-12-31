use super::*;
use wefton_foundation::core_error::JsonValue;

#[test]
fn dispatcher_binding_refuses_wrong_target_state_and_role() {
    for (state, from, to) in [
        ("ASSIGNED", fixtures::WORKER_ID, fixtures::LEAD_ID),
        ("REPORTED", fixtures::WORKER_ID, fixtures::WORKER2_ID),
        ("ASSIGNED", fixtures::WORKER2_ID, fixtures::WORKER_ID),
    ] {
        let fx = fixtures::fx();
        let assignee = if from == fixtures::WORKER2_ID {
            fixtures::WORKER_ID
        } else {
            fixtures::WORKER2_ID
        };
        fixtures::raw_task(&fx, "task-d", state, Some(assignee), &[]);
        fixtures::raw_set(
            &fx,
            "task-d",
            "dispatchedBy",
            JsonValue::String(from.into()),
        );
        let mut input = assignment("task-d");
        input.actor = format!("agent:{from}");
        input.from = from.into();
        input.to = to.into();
        assert!(wefton_messages::msg_send::send_message(&fixtures::sender(&fx), &input).is_err());
    }
}

#[test]
fn retired_dispatcher_cannot_reopen_assignment() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-d", "ASSIGNED", Some(fixtures::WORKER2_ID), &[]);
    fixtures::raw_set(
        &fx,
        "task-d",
        "dispatchedBy",
        JsonValue::String(fixtures::WORKER_ID.into()),
    );
    let mut input = assignment("task-d");
    input.actor = fixtures::WORKER.into();
    input.from = fixtures::WORKER_ID.into();
    input.to = fixtures::WORKER2_ID.into();
    let sender = fixtures::sender(&fx);
    let record = wefton_messages::msg_send::send_message(&sender, &input)
        .unwrap()
        .record;
    fx.agents
        .retired_dispatcher
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let error = wefton_messages::msg_send::reopen_on_task_assign(&sender, &record, &input.actor)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
}
