//! `wefton message resend --id <message-id>`: send the same message
//! again — its full text, its type, with an answer wanted. The way on
//! for a question that failed before it delivered: the new message
//! carries the old one's body unchanged and asks again. A message
//! still in flight is not re-sent (wait for it instead), delivered
//! work is never run again, and an already-resent message names its
//! successor instead of duplicating it.

use std::collections::BTreeMap;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use wefton_cli::cli_output::ExitCode;
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::{ContextPolicy, MessagePriority, MessageType};
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::n01_commands::shared::{
    Flags, inputs_of, io_failure, not_found_refusal, usage, with_services,
};

fn refused(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message,
        details: [("reason".to_owned(), JsonValue::String(reason.into()))].into(),
    }
}

fn text(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn parse_type(kind: &str) -> Option<MessageType> {
    match kind {
        "INFO" => Some(MessageType::Info),
        "QUESTION" => Some(MessageType::Question),
        "ANSWER" => Some(MessageType::Answer),
        "TASK_ASSIGN" => Some(MessageType::TaskAssign),
        "TASK_RESULT" => Some(MessageType::TaskResult),
        "REVIEW_REQUEST" => Some(MessageType::ReviewRequest),
        "REVIEW_RESULT" => Some(MessageType::ReviewResult),
        "BLOCKER" => Some(MessageType::Blocker),
        "APPROVAL_REQUEST" => Some(MessageType::ApprovalRequest),
        "CANCEL" => Some(MessageType::Cancel),
        "HEARTBEAT" => Some(MessageType::Heartbeat),
        "HANDOFF" => Some(MessageType::Handoff),
        _ => None,
    }
}

fn parse_priority(priority: &str) -> Option<MessagePriority> {
    match priority {
        "low" => Some(MessagePriority::Low),
        "normal" => Some(MessagePriority::Normal),
        "high" => Some(MessagePriority::High),
        "urgent" => Some(MessagePriority::Urgent),
        _ => None,
    }
}

fn parse_policy(policy: &str) -> Option<ContextPolicy> {
    match policy {
        "continue" => Some(ContextPolicy::Continue),
        "compact" => Some(ContextPolicy::Compact),
        "fresh" => Some(ContextPolicy::Fresh),
        _ => None,
    }
}

pub(super) fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        args.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::MESSAGE_RESEND,
    )?;
    if !matches!(flags.words.as_slice(), [verb] if verb == "resend") {
        return Err(usage(
            "usage: wefton message resend --id <message-id> --project <id> --actor <actor> / 用法：wefton message resend --id <訊息編號> --project <專案> --actor <操作者>",
        ));
    }
    let Some(id) = flags.value("id").filter(|id| !id.trim().is_empty()) else {
        return Err(usage(
            "usage: wefton message resend --id <message-id> --project <id> --actor <actor> / 用法：wefton message resend --id <訊息編號> --project <專案> --actor <操作者>",
        ));
    };
    let actor = flags.actor(context)?;
    let project = flags.project_required(context)?;
    let value = with_services(context, Some(&project), |set, handles| {
        resend(set, handles.as_ref(), &project, id, &actor)
    })
    .map_err(not_found_refusal)?;
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&value)
    )
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}

fn resend(
    set: &wefton_cli::compose::ServiceSet,
    messages: &dyn MessageService,
    project: &str,
    id: &str,
    actor: &str,
) -> Result<JsonValue, WeftonError> {
    let (state, _) = inputs_of(set)?;
    let store = state.state.project_store(project)?;
    let row = store
        .get("messages", id)?
        .ok_or_else(|| not_found_refusal(not_found(id)))?;
    if text(&row.fields, "project_id").as_deref() != Some(project) {
        return Err(not_found_refusal(not_found(id)));
    }
    let Some(from) = text(&row.fields, "from") else {
        return Err(integrity(id));
    };
    let Some(to) = text(&row.fields, "to") else {
        return Err(integrity(id));
    };
    let Some(kind) = text(&row.fields, "type") else {
        return Err(integrity(id));
    };
    let Some(message_type) = parse_type(&kind) else {
        return Err(integrity(id));
    };
    let JsonValue::Object(body) = row.fields.get("body").cloned().unwrap_or(JsonValue::Null) else {
        return Err(integrity(id));
    };
    // Only the sender, a human, or the project's leader may re-drive
    // a message; anything else fails closed.
    let leader = wefton_state_ports::leader_inbox::leader_of_record(store, project)?;
    let leads = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: leader.as_deref(),
    });
    if actor != format!("agent:{from}") && !leads {
        return Err(refused(
            "message_resend_forbidden",
            "refused: only the sender, the leader or a person may resend this message / 已拒絕：只有寄件者、負責人或本人可以重送此訊息"
                .to_string(),
        ));
    }
    let state = text(&row.fields, "delivery_state").unwrap_or_default();
    if matches!(state.as_str(), "QUEUED" | "ROUTED" | "INJECTED") {
        let command = wefton_foundation::next_command::command(&[
            "wait".to_string(),
            "--project".to_string(),
            project.to_string(),
            "--actor".to_string(),
            actor.to_string(),
            "--timeout".to_string(),
            "540".to_string(),
        ]);
        return Err(refused(
            "message_resend_in_flight",
            format!(
                "the message is still in flight; wait for its turn with `{command}` instead of re-sending it / 此訊息仍在傳送中；請用 `{command}` 等待，不要重送"
            ),
        ));
    }
    let task_id = text(&row.fields, "task_id")
        .or_else(|| text(&body, "taskId"))
        .or_else(|| text(&body, "task_id"));
    if let Some(task_id) = task_id.as_deref()
        && let Some(task) = store.get("tasks", task_id)?
    {
        let state = text(&task.fields, "state").unwrap_or_default();
        if matches!(
            state.as_str(),
            "REPORTED" | "VERIFIED" | "DONE" | "CANCELLED" | "FAILED"
        ) {
            let command = wefton_foundation::next_command::command(&[
                "task".to_string(),
                "show".to_string(),
                task_id.to_string(),
                "--project".to_string(),
                project.to_string(),
                "--actor".to_string(),
                actor.to_string(),
            ]);
            return Err(refused(
                "message_resend_task_closed",
                format!(
                    "the task already stands at {state} and must not run again; see `{command}` / 任務已至 {state}，不可重跑；請看 `{command}`"
                ),
            ));
        }
    }
    // No duplicate effect: a live successor answers already.
    if let Some(next) = text(&row.fields, "resentAs") {
        let live = store
            .get("messages", &next)?
            .and_then(|row| text(&row.fields, "delivery_state"))
            .is_some_and(|state| matches!(state.as_str(), "QUEUED" | "ROUTED" | "INJECTED"));
        if live {
            return Err(refused(
                "message_resend_duplicate",
                format!(
                    "this message was already re-sent as {next}, which is still open; wait for it instead of re-sending again / 此訊息已重送為 {next} 且尚未結案；請等待它，不要重複重送"
                ),
            ));
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let stem: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
        .take(40)
        .collect();
    let new_id = format!("resend-{}-{}-{}", stem, stamp, std::process::id());
    // Mark before sending: a crash between the two still names the
    // successor, and a failed send leaves a dangling mark the next
    // resend may supersede.
    store
        .update("messages", id, None, &mut |row| {
            row.fields
                .insert("resentAs".to_string(), JsonValue::String(new_id.clone()));
            Ok(Some(row.clone()))
        })
        .map_err(|_| {
            refused(
                "message_resend_unavailable",
                "resend is unavailable; run it again / 重送目前無法執行；請再試一次".to_string(),
            )
        })?;
    let priority = text(&row.fields, "priority").and_then(|priority| parse_priority(&priority));
    let policy = text(&row.fields, "contextPolicy")
        .and_then(|policy| parse_policy(&policy))
        .or(Some(ContextPolicy::Continue));
    let envelope = messages.send(&EnvelopeInput {
        project_id: project.to_string(),
        from: from.clone(),
        to: to.clone(),
        message_type,
        body,
        idempotency_key: format!("resend-{new_id}"),
        task_id,
        thread_id: text(&row.fields, "thread_id"),
        correlation_id: Some(id.to_string()),
        priority,
        response_required: Some(true),
        message_id: Some(new_id.clone()),
        context_policy: policy,
    })?;
    Ok(JsonValue::Object(BTreeMap::from([
        (
            "messageId".to_string(),
            JsonValue::String(envelope.message_id),
        ),
        ("resentFrom".to_string(), JsonValue::String(id.to_string())),
        ("to".to_string(), JsonValue::String(to)),
        ("type".to_string(), JsonValue::String(kind)),
    ])))
}

fn not_found(id: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!("message not found: {id} / 找不到訊息：{id}"),
        details: [(
            "reason".to_owned(),
            JsonValue::String("message_not_found".into()),
        )]
        .into(),
    }
}

fn integrity(id: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: format!(
            "message {id} is not a complete message; nothing was re-sent / 訊息 {id} 不完整；沒有重送任何訊息"
        ),
        details: [(
            "reason".to_owned(),
            JsonValue::String("message_invalid".into()),
        )]
        .into(),
    }
}
