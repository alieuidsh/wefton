//! A report line names its task itself. The turn that writes it may have been
//! woken by anything, so the line counts for that task when the writer holds
//! it now; where it cannot count, the writer and the leader hear why.

use super::*;
use wefton_contracts::{proto_envelope::EnvelopeInput, proto_vocab::MessageType};
use wefton_state_ports::store::InsertRecord;

/// The task the reply's report line names, when it is one this project has.
/// The line is found as the report itself finds it. Only a final answer is
/// read: the draft of an unfinished turn never reaches this reader.
pub(super) fn named_task(
    coordinator: &SessionCoordinator,
    project: &str,
    reply: &wefton_contracts::turn_text::FinalAnswer,
) -> Result<Option<String>, WeftonError> {
    let Some(name) =
        wefton_messages::task_lifecycle::report_line_task(reply.text()).filter(|id| plain_id(id))
    else {
        return Ok(None);
    };
    let store = coordinator._store.project_store(project)?;
    Ok(store
        .get("tasks", name)?
        .filter(|task| text(&task.fields, "projectId") == Some(project))
        .map(|_| name.to_string()))
}

pub(super) fn refused(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task_id: &str,
    en: &str,
    zh: &str,
) -> Result<(), WeftonError> {
    let store = coordinator._store.project_store(&turn.project_id)?;
    let agent = &turn.agent_id;
    let sentence = format!(
        "Your TASK_REPORT for {task_id} was not registered: {en}. / 你對 {task_id} 的 TASK_REPORT 沒有登記：{zh}。"
    );
    let row = InsertRecord {
        id: format!("refused:{}", turn.turn_id),
        fields: [
            ("projectId", JsonValue::String(turn.project_id.clone())),
            ("agentId", JsonValue::String(agent.clone())),
            ("taskId", JsonValue::String(task_id.into())),
            (
                "reason",
                JsonValue::String(format!("report_not_registered: {en} / {zh}")),
            ),
            (
                "count",
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
            ("refused", JsonValue::Bool(true)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect(),
    };
    match store.insert("turn-continuations", &row) {
        Err(error) if error.code != ErrorCode::Conflict => return Err(error),
        _ => {}
    }
    let Some(leader) = wefton_state_ports::leader_inbox::leader_of_record(store, &turn.project_id)?
        .or(coordinator._services.current_leader(&turn.project_id)?)
    else {
        return Ok(());
    };
    for (from, to, key) in [
        (leader.clone(), agent.clone(), "report-refused-writer"),
        (agent.clone(), leader.clone(), "report-refused-leader"),
    ] {
        if from == to {
            continue;
        }
        let input = EnvelopeInput {
            project_id: turn.project_id.clone(),
            from,
            to,
            message_type: MessageType::Info,
            body: [
                (
                    "kind".into(),
                    JsonValue::String("report_not_registered".into()),
                ),
                ("text".into(), JsonValue::String(sentence.clone())),
            ]
            .into(),
            idempotency_key: format!("{key}:{}", turn.turn_id),
            task_id: Some(task_id.into()),
            thread_id: None,
            correlation_id: Some(turn.message_id.clone()),
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        };
        wefton_feature_ports::notice_policy::send_addressed_user_notice(
            coordinator._services.as_ref(),
            &input,
        )?;
    }
    Ok(())
}
