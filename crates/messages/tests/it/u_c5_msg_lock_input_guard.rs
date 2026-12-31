use crate::task_lifecycle_fakes as fixtures;

use std::collections::BTreeMap;
use wefton_contracts::proto_vocab::MessageType;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_messages::msg_send::{SendRequest, message_sender, reopen_on_task_assign, send_message};
use wefton_messages::task_lifecycle::{cancel_task, create_task, get_task, waive_dependency};

fn sender(fx: &fixtures::Fx) -> wefton_messages::msg_send::MessageSender {
    message_sender(
        fx.state.clone(),
        fx.agents.clone(),
        fx.tasks.clone(),
        fx.clock.clone(),
    )
}

fn request() -> SendRequest {
    SendRequest {
        project_id: fixtures::PROJECT.to_string(),
        from: fixtures::WORKER_ID.to_string(),
        to: fixtures::LEAD_ID.to_string(),
        message_type: MessageType::Info,
        body: BTreeMap::new(),
        task_id: None,
        response_required: false,
        idempotency_key: "guard-control".to_string(),
        priority: None,
        context_policy: None,
        actor: fixtures::WORKER.to_string(),
    }
}

fn nul_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "project id must not contain NUL".to_string(),
        details: BTreeMap::new(),
    }
}

#[test]
fn injected_nul_send_is_refused_before_store_and_valid_send_succeeds() {
    let fx = fixtures::fx();
    let mut input = request();
    input.project_id = "p\0q".to_string();
    let before = fixtures::store_operations(&fx);
    assert_eq!(send_message(&sender(&fx), &input).unwrap_err(), nul_error());
    assert_eq!(fixtures::store_operations(&fx), before);
    let result = send_message(&sender(&fx), &request()).unwrap();
    assert_eq!(result.record.envelope.project_id, fixtures::PROJECT);
    assert!(
        fixtures::store_operations(&fx)
            .iter()
            .any(|(op, _)| op == "lock")
    );
}

#[test]
fn injected_nul_envelope_is_refused_before_store_and_valid_reopen_succeeds() {
    let fx = fixtures::fx();
    let task = fixtures::must_create(&fx, &fixtures::req(fixtures::HUMAN));
    assert_eq!(get_task(&fx.tasks, &task.id).unwrap().id, task.id);
    let mut record = send_message(&sender(&fx), &request()).unwrap().record;
    record.envelope.message_type = MessageType::TaskAssign;
    record.envelope.task_id = Some(task.id.clone());
    let mut injected = record.clone();
    injected.envelope.project_id = "p\0q".to_string();
    let before = fixtures::store_operations(&fx);
    assert_eq!(
        reopen_on_task_assign(&sender(&fx), &injected, fixtures::HUMAN).unwrap_err(),
        nul_error()
    );
    assert_eq!(fixtures::store_operations(&fx), before);
    assert_eq!(
        reopen_on_task_assign(&sender(&fx), &record, fixtures::HUMAN)
            .unwrap()
            .unwrap()
            .id,
        task.id
    );
}

#[test]
fn injected_nul_task_project_is_refused_before_store_and_valid_create_succeeds() {
    let fx = fixtures::fx();
    let mut input = fixtures::req(fixtures::HUMAN);
    input.project_id = "p\0q".to_string();
    let before = fixtures::store_operations(&fx);
    assert_eq!(create_task(&fx.tasks, &input).unwrap_err(), nul_error());
    assert_eq!(fixtures::store_operations(&fx), before);
    let task = create_task(&fx.tasks, &fixtures::req(fixtures::HUMAN)).unwrap();
    assert_eq!(get_task(&fx.tasks, &task.id).unwrap().id, task.id);
    assert!(
        fixtures::store_operations(&fx)
            .iter()
            .any(|(op, _)| op == "lock")
    );
}

#[test]
fn injected_nul_stored_project_is_refused_before_lock_or_write() {
    let fx = fixtures::fx();
    let task = fixtures::must_create(&fx, &fixtures::req(fixtures::HUMAN));
    fixtures::raw_set(
        &fx,
        &task.id,
        "projectId",
        JsonValue::String("p\0q".to_string()),
    );
    let before = fixtures::store_operations(&fx);
    assert_eq!(
        waive_dependency(&fx.tasks, &task.id, "upstream", fixtures::HUMAN).unwrap_err(),
        nul_error(),
    );
    let after_waive = fixtures::store_operations(&fx);
    assert_eq!(after_waive.len(), before.len() + 1);
    assert_eq!(after_waive[before.len()].0, format!("get:{}", task.id));
    assert_eq!(
        cancel_task(&fx.tasks, &task.id, fixtures::HUMAN).unwrap_err(),
        nul_error()
    );
    let after_cancel = fixtures::store_operations(&fx);
    assert_eq!(after_cancel.len(), after_waive.len() + 1);
    assert_eq!(
        after_cancel[after_waive.len()].0,
        format!("get:{}", task.id)
    );
}
