use std::collections::BTreeMap;

use wefton_contracts::proto_envelope::Envelope;
use wefton_contracts::proto_vocab::{ContextPolicy, DeliveryState, MessagePriority, MessageType};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_state_ports::store::{StorePort, StoredRecord};

use super::{
    DigestEntry, DigestRow, InboxDigest, InboxEntry, InboxPage, MessageCategory, MessageQuery,
    MessageStatus, QueueItem, QueuePage, UsageNoticeRow, WithdrawRefusal,
};
use crate::msg_send::MessageRecord;

pub(super) fn message_query(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    tokens: std::sync::Arc<dyn wefton_feature_ports::usage_reading::TokenSource>,
) -> MessageQuery {
    MessageQuery {
        _state: state,
        _agents: agents,
        _tokens: tokens,
    }
}

const MESSAGES: &str = "messages";
const AGENTS: &str = "agents";
pub(super) const TASKS: &str = "tasks";
const RUNS: &str = "runs";

pub(super) fn store(query: &MessageQuery) -> &dyn StorePort {
    query._state.store()
}

fn held() -> wefton_foundation::redact::HeldValueRegistry {
    wefton_foundation::redact::held_value_registry()
}

pub(super) fn not_found(message: &str, reason: &str) -> WeftonError {
    let details = BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]);
    wefton_error(ErrorCode::NotFound, message, &details, &held())
}

fn forbidden(message: &str, reason: &str) -> WeftonError {
    let details = BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]);
    wefton_error(ErrorCode::Forbidden, message, &details, &held())
}

pub(super) fn text(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

pub(super) fn u64_field(
    fields: &BTreeMap<String, JsonValue>,
    key: &str,
) -> Result<u64, WeftonError> {
    match fields.get(key) {
        None => Ok(0),
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => Ok(*v),
        Some(JsonValue::Number(JsonNumber::Signed(v))) if *v >= 0 => Ok(*v as u64),
        Some(JsonValue::String(s)) => s.parse().map_err(|_| invalid_field(key)),
        _ => Err(invalid_field(key)),
    }
}

pub(super) fn invalid_field(field: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        &format!("invalid stored {field}"),
        &BTreeMap::new(),
        &held(),
    )
}

fn parse_delivery(state: &str) -> Result<DeliveryState, WeftonError> {
    Ok(match state {
        "QUEUED" => DeliveryState::Queued,
        "ROUTED" => DeliveryState::Routed,
        "INJECTED" => DeliveryState::Injected,
        "ACKNOWLEDGED" => DeliveryState::Acknowledged,
        "FAILED" => DeliveryState::Failed,
        "EXPIRED" => DeliveryState::Expired,
        "WITHDRAWN" => DeliveryState::Withdrawn,
        _ => return Err(invalid_field("delivery_state")),
    })
}

fn parse_message_type(raw: &str) -> Result<MessageType, WeftonError> {
    Ok(match raw {
        "INFO" => MessageType::Info,
        "QUESTION" => MessageType::Question,
        "ANSWER" => MessageType::Answer,
        "TASK_ASSIGN" => MessageType::TaskAssign,
        "TASK_RESULT" => MessageType::TaskResult,
        "REVIEW_REQUEST" => MessageType::ReviewRequest,
        "REVIEW_RESULT" => MessageType::ReviewResult,
        "BLOCKER" => MessageType::Blocker,
        "APPROVAL_REQUEST" => MessageType::ApprovalRequest,
        "CANCEL" => MessageType::Cancel,
        "HEARTBEAT" => MessageType::Heartbeat,
        "HANDOFF" => MessageType::Handoff,
        _ => return Err(invalid_field("type")),
    })
}

fn body_map(fields: &BTreeMap<String, JsonValue>) -> BTreeMap<String, JsonValue> {
    match fields.get("body") {
        Some(JsonValue::Object(map)) => map.clone(),
        _ => BTreeMap::new(),
    }
}

fn message_record(stored: &StoredRecord) -> Result<MessageRecord, WeftonError> {
    let fields = &stored.fields;
    let optional = |key: &str| fields.get(key).and_then(text).map(str::to_string);
    let priority = match fields.get("priority").and_then(text).unwrap_or("normal") {
        "low" => MessagePriority::Low,
        "normal" => MessagePriority::Normal,
        "high" => MessagePriority::High,
        "urgent" => MessagePriority::Urgent,
        _ => return Err(invalid_field("priority")),
    };
    let context_policy = match fields.get("contextPolicy").and_then(text) {
        None => None,
        Some("continue") => Some(ContextPolicy::Continue),
        Some("compact") => Some(ContextPolicy::Compact),
        Some("fresh") => Some(ContextPolicy::Fresh),
        Some(_) => return Err(invalid_field("contextPolicy")),
    };
    let envelope = Envelope {
        schema_version: optional("schema_version").unwrap_or_else(|| "1.0".to_string()),
        message_id: optional("message_id").unwrap_or_else(|| stored.id.clone()),
        project_id: optional("project_id").unwrap_or_default(),
        from: optional("from").unwrap_or_default(),
        to: optional("to").unwrap_or_default(),
        message_type: parse_message_type(fields.get("type").and_then(text).unwrap_or("INFO"))?,
        body: body_map(fields),
        idempotency_key: optional("idempotency_key").unwrap_or_else(|| "legacy".to_string()),
        task_id: optional("task_id"),
        thread_id: optional("thread_id"),
        correlation_id: optional("correlation_id"),
        priority,
        response_required: match fields.get("response_required") {
            Some(JsonValue::Bool(v)) => *v,
            _ => false,
        },
        context_policy,
    };
    Ok(MessageRecord {
        envelope,
        id: stored.id.clone(),
        seq: u64_field(fields, "seq")?,
        delivery_state: parse_delivery(
            fields
                .get("delivery_state")
                .and_then(text)
                .unwrap_or("QUEUED"),
        )?,
        queued_at: crate::msg_send::parse_queued_time(fields.get("queued_at").and_then(text))?,
        outcome: optional("outcome"),
    })
}

fn list_messages(
    store: &dyn StorePort,
    predicate: &dyn Fn(&MessageRecord) -> bool,
) -> Result<Vec<MessageRecord>, WeftonError> {
    let rows = store.list(MESSAGES, &|_| true)?;
    let mut result = Vec::new();
    for row in rows {
        let message = message_record(&row)?;
        if predicate(&message) {
            result.push(message);
        }
    }
    Ok(result)
}

fn message_category(message_type: MessageType) -> MessageCategory {
    match message_type {
        MessageType::Answer
        | MessageType::TaskAssign
        | MessageType::Question
        | MessageType::Blocker => MessageCategory::Action,
        _ => MessageCategory::Notice,
    }
}

pub(super) fn agent_name(
    store: &dyn StorePort,
    agent_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(store
        .get(AGENTS, agent_id)?
        .and_then(|row| row.fields.get("name").and_then(text).map(str::to_string)))
}

fn agent_project(store: &dyn StorePort, agent_id: &str) -> Result<Option<String>, WeftonError> {
    Ok(store.get(AGENTS, agent_id)?.and_then(|row| {
        row.fields
            .get("projectId")
            .and_then(text)
            .map(str::to_string)
    }))
}

fn agent_busy_message(
    store: &dyn StorePort,
    agent_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(store.get(AGENTS, agent_id)?.and_then(|row| {
        let turn = row.fields.get("currentTurn")?;
        let JsonValue::Object(map) = turn else {
            return None;
        };
        map.get("messageId").and_then(text).map(str::to_string)
    }))
}

fn is_human_actor(actor: &str) -> bool {
    actor.starts_with("human:") && actor.len() > 6
}

fn actor_agent_id(actor: &str) -> Option<&str> {
    actor.strip_prefix("agent:")
}

fn withdrawable(state: DeliveryState) -> bool {
    matches!(state, DeliveryState::Queued | DeliveryState::Routed)
}

pub(super) fn inbox_page(
    query: &MessageQuery,
    agent_id: &str,
    cursor: u64,
    limit: u32,
    queue_view: bool,
    project_id: Option<&str>,
) -> Result<InboxPage, WeftonError> {
    let store = store(query);
    let agent = store
        .get(AGENTS, agent_id)?
        .ok_or_else(|| not_found("agent not found", "agent_not_found"))?;
    let project = project_id.or_else(|| agent.fields.get("projectId").and_then(text));
    let cap = limit.min(super::inbox_max_limit());
    let mut rows = list_messages(store, &|message| {
        message.envelope.to == agent_id
            && project == Some(message.envelope.project_id.as_str())
            && message.seq > cursor
            && message.delivery_state != DeliveryState::Withdrawn
            && (!queue_view
                || matches!(
                    message.delivery_state,
                    DeliveryState::Queued | DeliveryState::Routed | DeliveryState::Injected
                ))
    })?;
    rows.sort_by_key(|row| row.seq);
    rows.truncate(cap as usize);
    let next_cursor = rows.last().map(|row| row.seq).unwrap_or(cursor);
    let mut names = BTreeMap::new();
    let mut messages = Vec::new();
    for mut record in rows {
        if !queue_view
            && record.envelope.body.get("useStoredTaskBrief") == Some(&JsonValue::Bool(true))
            && let Some(task) = record.envelope.task_id.as_deref()
            && let Some(row) = store.get("tasks", task)?
            && row.fields.get("projectId").and_then(text) == project
            && let Some(brief) = wefton_contracts::dispatch_directives::task_brief(&row.fields)
            && row.fields.get("briefSha256").is_none_or(|hash| {
                hash == &JsonValue::String(wefton_foundation::sha256_hex(brief.as_bytes()))
            })
        {
            record
                .envelope
                .body
                .insert("text".into(), JsonValue::String(brief.to_owned()));
        }
        let from = record.envelope.from.clone();
        let category = message_category(record.envelope.message_type.clone());
        if let std::collections::btree_map::Entry::Vacant(entry) = names.entry(from.clone()) {
            entry.insert(agent_name(store, &from)?);
        }
        let from_name = names.get(&from).cloned().flatten();
        messages.push(InboxEntry {
            record,
            category,
            from_name,
        });
    }
    Ok(InboxPage {
        messages,
        next_cursor,
    })
}

pub(super) fn queue_page(
    query: &MessageQuery,
    agent_id: &str,
    actor: &str,
    cursor: u64,
    limit: u32,
) -> Result<QueuePage, WeftonError> {
    let store = store(query);
    if !is_human_actor(actor) {
        let Some(actor_id) = actor_agent_id(actor) else {
            return Err(forbidden(
                "an agent may read only its own inbox",
                "inbox_not_own",
            ));
        };
        if actor_id != agent_id {
            return Err(forbidden(
                "an agent may read only its own inbox",
                "inbox_not_own",
            ));
        }
    }
    let page = inbox_page(query, agent_id, cursor, limit, true, None)?;
    let consuming_id = agent_busy_message(store, agent_id)?;
    let items = page
        .messages
        .into_iter()
        .map(|entry| {
            let message = &entry.record;
            let withdraw_reason = if !is_human_actor(actor)
                && actor_agent_id(actor) != Some(message.envelope.from.as_str())
            {
                Some(WithdrawRefusal::NotSender)
            } else if !withdrawable(message.delivery_state.clone()) {
                Some(WithdrawRefusal::NotWithdrawable)
            } else {
                None
            };
            QueueItem {
                id: message.id.clone(),
                from: message.envelope.from.clone(),
                message_type: message.envelope.message_type.clone(),
                status: message.delivery_state.clone(),
                seq: message.seq,
                consuming: consuming_id.as_deref() == Some(message.id.as_str()),
                may_withdraw: withdraw_reason.is_none(),
                withdraw_reason,
            }
        })
        .collect();
    Ok(QueuePage {
        agent_id: agent_id.to_string(),
        items,
        next_cursor: page.next_cursor,
    })
}

fn run_id_for_request(
    store: &dyn StorePort,
    agent_id: &str,
    message_id: &str,
) -> Result<Option<String>, WeftonError> {
    let rows = store.list(RUNS, &|row: &StoredRecord| {
        let owner = row.fields.get("agentId").and_then(text);
        owner == Some(agent_id)
    })?;
    for row in rows {
        let req = row.fields.get("requestMessageId").and_then(text);
        if req == Some(message_id) {
            return Ok(row.fields.get("runId").and_then(text).map(str::to_string));
        }
    }
    Ok(None)
}

fn is_answer_to(reply: &MessageRecord, request: &MessageRecord) -> bool {
    reply.envelope.project_id == request.envelope.project_id
        && reply.envelope.body.get("inReplyTo").and_then(text) == Some(request.id.as_str())
        && reply.envelope.from == request.envelope.to
        && reply.envelope.to == request.envelope.from
        && reply.envelope.message_type == MessageType::Answer
}

pub(super) fn answer_to(
    store: &dyn StorePort,
    request: &MessageRecord,
) -> Result<Option<MessageRecord>, WeftonError> {
    Ok(
        list_messages(store, &|message| is_answer_to(message, request))?
            .into_iter()
            .max_by_key(|row| row.seq),
    )
}

pub(super) fn request_reply(
    store: &dyn StorePort,
    project_id: &str,
    message_id: &str,
) -> Result<(Option<String>, bool), WeftonError> {
    let request = match store.get(MESSAGES, message_id)? {
        Some(stored) => {
            let request = message_record(&stored)?;
            if request.envelope.project_id != project_id {
                return Ok((None, false));
            }
            Some(request)
        }
        None => None,
    };
    let reply = match &request {
        Some(request) => answer_to(store, request)?.map(|row| row.id),
        None => None,
    };
    let other_answer = if reply.is_some() {
        false
    } else {
        !list_messages(store, &|message| {
            message.envelope.message_type == MessageType::Answer
                && message.envelope.project_id == project_id
                && message
                    .envelope
                    .body
                    .get("inReplyTo")
                    .and_then(text)
                    .is_some_and(|target| !target.is_empty() && target != message_id)
        })?
        .is_empty()
    };
    Ok((reply, other_answer))
}

pub(super) fn message_status(
    query: &MessageQuery,
    message_id: &str,
) -> Result<MessageStatus, WeftonError> {
    let store = store(query);
    let stored = store
        .get(MESSAGES, message_id)?
        .ok_or_else(|| not_found("message not found", "message_not_found"))?;
    let record = message_record(&stored)?;
    let reply = answer_to(store, &record)?;
    let reply_run = reply.as_ref().and_then(|row| {
        row.envelope
            .body
            .get("runId")
            .or_else(|| row.envelope.body.get("run_id"))
            .and_then(text)
            .map(str::to_string)
    });
    let stored_run = stored
        .fields
        .get("run_id")
        .and_then(text)
        .map(str::to_string);
    let run_id = match stored_run.or(reply_run) {
        Some(id) => Some(id),
        None => run_id_for_request(store, &record.envelope.to, message_id)?,
    };
    let reply_refusals = reply
        .as_ref()
        .and_then(|row| row.envelope.body.get("directiveRefusals"))
        .and_then(|value| match value {
            JsonValue::Array(items) => Some(items.clone()),
            _ => None,
        })
        .unwrap_or_default();
    Ok(MessageStatus {
        record,
        run_id,
        reply_message_id: reply.map(|row| row.id),
        reply_refusals,
    })
}

fn digest_text(body: &BTreeMap<String, JsonValue>) -> String {
    body.get("text")
        .or_else(|| body.get("summary"))
        .and_then(text)
        .unwrap_or("")
        .to_string()
}

fn is_usage_notice(message: &MessageRecord) -> bool {
    if message.envelope.message_type != MessageType::Info {
        return false;
    }
    let kind = message
        .envelope
        .body
        .get("kind")
        .and_then(text)
        .unwrap_or("");
    let text = digest_text(&message.envelope.body);
    let hay = format!("{kind} {text}").to_lowercase();
    hay.contains("usage") || hay.contains("quota")
}

fn latest_kind(message_type: MessageType) -> bool {
    matches!(message_type, MessageType::Answer | MessageType::TaskResult)
}

fn open_kind(message_type: MessageType) -> bool {
    matches!(message_type, MessageType::Blocker | MessageType::Question)
}

pub(super) fn inbox_digest(
    query: &MessageQuery,
    agent_id: &str,
    project_id: Option<&str>,
) -> Result<InboxDigest, WeftonError> {
    let store = store(query);
    let resolved_project = match project_id {
        Some(id) => id.to_string(),
        None => agent_project(store, agent_id)?
            .ok_or_else(|| not_found("agent not found", "agent_not_found"))?,
    };
    let mut cursor = 0;
    let mut all = Vec::new();
    loop {
        let page = inbox_page(
            query,
            agent_id,
            cursor,
            super::inbox_max_limit(),
            false,
            Some(&resolved_project),
        )?;
        if page.messages.is_empty() {
            break;
        }
        cursor = page.next_cursor;
        all.extend(page.messages.into_iter().map(|entry| entry.record));
        if cursor == 0 {
            break;
        }
    }
    let task_rows = store.list(TASKS, &|row: &StoredRecord| {
        row.fields.get("projectId").and_then(text) == Some(resolved_project.as_str())
    })?;
    let mut task_title = BTreeMap::new();
    for row in task_rows {
        let title = row
            .fields
            .get("description")
            .and_then(text)
            .map(str::to_string);
        task_title.insert(row.id.clone(), title);
    }
    let mut grouped: BTreeMap<String, DigestRow> = BTreeMap::new();
    let mut usage_notices = Vec::new();
    for message in all {
        if message.envelope.project_id != resolved_project {
            continue;
        }
        if is_usage_notice(&message) {
            usage_notices.push(UsageNoticeRow {
                id: message.id.clone(),
                seq: message.seq,
                task_id: message.envelope.task_id.clone(),
                from: message.envelope.from.clone(),
                text: digest_text(&message.envelope.body),
            });
            continue;
        }
        let task_id = message.envelope.task_id.clone();
        let worker = message.envelope.from.clone();
        let key = format!("{}:{}", task_id.clone().unwrap_or_default(), worker);
        let worker_name = agent_name(store, &worker)?;
        let entry = grouped.entry(key).or_insert_with(|| DigestRow {
            task_id: task_id.clone(),
            task: task_id
                .as_ref()
                .and_then(|id| task_title.get(id))
                .cloned()
                .flatten(),
            worker: worker.clone(),
            worker_name,
            latest: None,
            open: Vec::new(),
        });
        let digest_entry = DigestEntry {
            id: message.id.clone(),
            message_type: message.envelope.message_type.clone(),
            seq: message.seq,
            text: digest_text(&message.envelope.body),
        };
        let message_type = message.envelope.message_type.clone();
        if latest_kind(message_type.clone()) {
            let replace = entry
                .latest
                .as_ref()
                .map(|prev| message.seq > prev.seq)
                .unwrap_or(true);
            if replace {
                entry.latest = Some(digest_entry);
            }
        } else if open_kind(message_type) {
            entry.open.push(digest_entry);
        }
    }
    let mut rows: Vec<DigestRow> = grouped
        .into_values()
        .filter(|row| row.latest.is_some() || !row.open.is_empty())
        .collect();
    rows.sort_by(|left, right| {
        let lt = left.task_id.clone().unwrap_or_default();
        let rt = right.task_id.clone().unwrap_or_default();
        lt.cmp(&rt).then_with(|| left.worker.cmp(&right.worker))
    });
    Ok(InboxDigest {
        project_id: resolved_project,
        agent_id: agent_id.to_string(),
        rows,
        usage_notices,
    })
}
