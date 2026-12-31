use super::*;
pub fn message_fields(
    envelope: &Envelope,
    seq: u64,
    queued_at: &str,
) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    fields.insert(
        "schema_version".to_string(),
        JsonValue::String(envelope.schema_version.clone()),
    );
    fields.insert(
        "message_id".to_string(),
        JsonValue::String(envelope.message_id.clone()),
    );
    fields.insert(
        "project_id".to_string(),
        JsonValue::String(envelope.project_id.clone()),
    );
    fields.insert("from".to_string(), JsonValue::String(envelope.from.clone()));
    fields.insert("to".to_string(), JsonValue::String(envelope.to.clone()));
    fields.insert(
        "type".to_string(),
        JsonValue::String(message_type_text(&envelope.message_type).to_string()),
    );
    fields.insert("body".to_string(), JsonValue::Object(envelope.body.clone()));
    fields.insert(
        "idempotency_key".to_string(),
        JsonValue::String(envelope.idempotency_key.clone()),
    );
    if let Some(value) = &envelope.task_id {
        fields.insert("task_id".to_string(), JsonValue::String(value.clone()));
    }
    fields.insert("thread_id".to_string(), optional_text(&envelope.thread_id));
    fields.insert(
        "correlation_id".to_string(),
        optional_text(&envelope.correlation_id),
    );
    fields.insert(
        "priority".to_string(),
        JsonValue::String(priority_text(&envelope.priority).to_string()),
    );
    fields.insert(
        "response_required".to_string(),
        JsonValue::Bool(envelope.response_required),
    );
    fields.insert(
        "contextPolicy".to_string(),
        match &envelope.context_policy {
            Some(value) => JsonValue::String(context_policy_text(value).to_string()),
            None => JsonValue::Null,
        },
    );
    fields.insert(
        "seq".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(seq)),
    );
    fields.insert(
        "delivery_state".to_string(),
        JsonValue::String(delivery_state_text(DeliveryState::Queued).to_string()),
    );
    fields.insert(
        "queued_at".to_string(),
        JsonValue::String(queued_at.to_string()),
    );
    fields.insert("outcome".to_string(), JsonValue::Null);
    fields
}

pub(super) fn decode_message(stored: &StoredRecord) -> Result<MessageRecord, WeftonError> {
    let fields = &stored.fields;
    let message_type = parse_message_type(&str_field(fields, "type")).ok_or_else(|| {
        refuse(
            ErrorCode::IntegrityFailure,
            "stored message has an unknown message type".to_string(),
        )
    })?;
    let context_policy = match opt_field(fields, "contextPolicy") {
        Some(value) => Some(parse_context_policy(&value)?),
        None => None,
    };
    let envelope = Envelope {
        schema_version: str_field(fields, "schema_version"),
        message_id: str_field(fields, "message_id"),
        project_id: str_field(fields, "project_id"),
        from: str_field(fields, "from"),
        to: str_field(fields, "to"),
        message_type,
        body: object_field(fields, "body").unwrap_or_default(),
        idempotency_key: str_field(fields, "idempotency_key"),
        task_id: opt_field(fields, "task_id"),
        thread_id: opt_field(fields, "thread_id"),
        correlation_id: opt_field(fields, "correlation_id"),
        priority: parse_priority(&str_field(fields, "priority")).ok_or_else(|| {
            refuse(
                ErrorCode::InvalidInput,
                "invalid stored priority".to_string(),
            )
        })?,
        response_required: flag_field(fields, "response_required", false),
        context_policy,
    };
    let delivery_state =
        parse_delivery_state(&str_field(fields, "delivery_state")).ok_or_else(|| {
            refuse(
                ErrorCode::IntegrityFailure,
                "stored message has an unknown delivery state".to_string(),
            )
        })?;
    let queued_at = parse_queued_time(fields.get("queued_at").and_then(|v| match v {
        JsonValue::String(value) => Some(value.as_str()),
        _ => None,
    }))?;
    Ok(MessageRecord {
        envelope,
        id: stored.id.clone(),
        seq: message_sequence(stored),
        delivery_state,
        queued_at,
        outcome: opt_field(fields, "outcome"),
    })
}

pub(super) fn project_field_is(record: &StoredRecord, key: &str, text: &str) -> bool {
    record
        .fields
        .get(key)
        .is_some_and(|value| *value == JsonValue::String(text.to_string()))
}

pub(super) fn key_field_is(record: &StoredRecord, field: &str, text: &str) -> bool {
    record
        .fields
        .get(field)
        .is_some_and(|value| *value == JsonValue::String(text.to_string()))
}

pub(super) fn str_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> String {
    match fields.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    }
}

pub(super) fn opt_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

pub(super) fn object_field(
    fields: &BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<BTreeMap<String, JsonValue>> {
    match fields.get(key) {
        Some(JsonValue::Object(value)) => Some(value.clone()),
        _ => None,
    }
}

pub(super) fn num_field(fields: &BTreeMap<String, JsonValue>, key: &str, default: u64) -> u64 {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => *value as u64,
        _ => default,
    }
}

pub(super) fn flag_field(fields: &BTreeMap<String, JsonValue>, key: &str, default: bool) -> bool {
    match fields.get(key) {
        Some(JsonValue::Bool(value)) => *value,
        _ => default,
    }
}

pub(super) fn optional_text(value: &Option<String>) -> JsonValue {
    match value {
        Some(text) => JsonValue::String(text.clone()),
        None => JsonValue::Null,
    }
}

pub(super) fn message_type_text(message_type: &MessageType) -> &'static str {
    match message_type {
        MessageType::Info => "INFO",
        MessageType::Question => "QUESTION",
        MessageType::Answer => "ANSWER",
        MessageType::TaskAssign => "TASK_ASSIGN",
        MessageType::TaskResult => "TASK_RESULT",
        MessageType::ReviewRequest => "REVIEW_REQUEST",
        MessageType::ReviewResult => "REVIEW_RESULT",
        MessageType::Blocker => "BLOCKER",
        MessageType::ApprovalRequest => "APPROVAL_REQUEST",
        MessageType::Cancel => "CANCEL",
        MessageType::Heartbeat => "HEARTBEAT",
        MessageType::Handoff => "HANDOFF",
    }
}

pub(super) fn parse_message_type(text: &str) -> Option<MessageType> {
    match text {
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

pub(super) fn priority_text(priority: &MessagePriority) -> &'static str {
    match priority {
        MessagePriority::Low => "low",
        MessagePriority::Normal => "normal",
        MessagePriority::High => "high",
        MessagePriority::Urgent => "urgent",
    }
}

pub(super) fn parse_priority(text: &str) -> Option<MessagePriority> {
    match text {
        "low" => Some(MessagePriority::Low),
        "normal" => Some(MessagePriority::Normal),
        "high" => Some(MessagePriority::High),
        "urgent" => Some(MessagePriority::Urgent),
        _ => None,
    }
}

pub(super) fn delivery_state_text(state: DeliveryState) -> &'static str {
    match state {
        DeliveryState::Queued => "QUEUED",
        DeliveryState::Routed => "ROUTED",
        DeliveryState::Injected => "INJECTED",
        DeliveryState::Acknowledged => "ACKNOWLEDGED",
        DeliveryState::Failed => "FAILED",
        DeliveryState::Expired => "EXPIRED",
        DeliveryState::Withdrawn => "WITHDRAWN",
    }
}

pub(super) fn parse_delivery_state(text: &str) -> Option<DeliveryState> {
    match text {
        "QUEUED" => Some(DeliveryState::Queued),
        "ROUTED" => Some(DeliveryState::Routed),
        "INJECTED" => Some(DeliveryState::Injected),
        "ACKNOWLEDGED" => Some(DeliveryState::Acknowledged),
        "FAILED" => Some(DeliveryState::Failed),
        "EXPIRED" => Some(DeliveryState::Expired),
        "WITHDRAWN" => Some(DeliveryState::Withdrawn),
        _ => None,
    }
}

pub(super) fn context_policy_text(policy: &ContextPolicy) -> &'static str {
    match policy {
        ContextPolicy::Continue => "continue",
        ContextPolicy::Compact => "compact",
        ContextPolicy::Fresh => "fresh",
    }
}

pub(super) fn put(patch: &mut BTreeMap<String, JsonValue>, key: &str, value: JsonValue) {
    patch.insert(key.to_string(), value);
}

pub(super) fn put_state(patch: &mut BTreeMap<String, JsonValue>, state: &str) {
    put(patch, "state", JsonValue::String(state.to_string()));
}

pub(crate) fn parse_queued_time(value: Option<&str>) -> Result<SystemTime, WeftonError> {
    value.and_then(message_time::decode_time).ok_or_else(|| {
        refuse(
            ErrorCode::InvalidInput,
            "invalid stored queued_at".to_string(),
        )
    })
}

/// Read the sequence from a message or its project counter using the same
/// fallback for ordinary sends and transfer notices.
pub fn message_sequence(record: &StoredRecord) -> u64 {
    num_field(&record.fields, "seq", 0)
}

/// Check the persisted assignment, never an epoch supplied in the message body.
pub fn check_assignment(
    store: &dyn wefton_state_ports::store::StorePort,
    message: &StoredRecord,
    agent: &str,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::required_checks::{self, RETURN};
    use wefton_task_rules::task_authority::{check_task_owner, owner_epoch, owner_fenced};
    let check_return = message
        .fields
        .get("body")
        .and_then(required_checks::object)
        .filter(|body| body.get(RETURN) == Some(&JsonValue::Bool(true)))
        .filter(|_| key_field_is(message, "type", "QUESTION"));
    if !key_field_is(message, "type", "TASK_ASSIGN") && check_return.is_none() {
        return Ok(());
    }
    let Some(id) = opt_field(&message.fields, "task_id") else {
        return Ok(());
    };
    let task = store.get(TASKS, &id)?.ok_or_else(owner_fenced)?;
    if !key_field_is(message, "to", agent)
        || !project_field_is(
            &task,
            "projectId",
            &str_field(&message.fields, "project_id"),
        )
    {
        return Err(owner_fenced());
    }
    check_task_owner(
        opt_field(&task.fields, "assignee").as_deref(),
        agent,
        task.fields.get("ownerEpoch"),
        owner_epoch(message.fields.get("ownerEpoch"))?,
    )
}
