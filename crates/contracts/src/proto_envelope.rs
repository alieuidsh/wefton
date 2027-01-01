use crate::proto_vocab::{ContextPolicy, MessagePriority, MessageType};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};

const SCHEMA_VERSION: &str = "1.0";

pub const IDEMPOTENCY_KEY_REUSED: &str = "idempotency_key_reused";
pub const MESSAGE_ID_REUSED: &str = "message_id_reused";

const TYPES: [(&str, MessageType); 12] = [
    ("INFO", MessageType::Info),
    ("QUESTION", MessageType::Question),
    ("ANSWER", MessageType::Answer),
    ("TASK_ASSIGN", MessageType::TaskAssign),
    ("TASK_RESULT", MessageType::TaskResult),
    ("REVIEW_REQUEST", MessageType::ReviewRequest),
    ("REVIEW_RESULT", MessageType::ReviewResult),
    ("BLOCKER", MessageType::Blocker),
    ("APPROVAL_REQUEST", MessageType::ApprovalRequest),
    ("CANCEL", MessageType::Cancel),
    ("HEARTBEAT", MessageType::Heartbeat),
    ("HANDOFF", MessageType::Handoff),
];

const PRIORITIES: [(&str, MessagePriority); 4] = [
    ("low", MessagePriority::Low),
    ("normal", MessagePriority::Normal),
    ("high", MessagePriority::High),
    ("urgent", MessagePriority::Urgent),
];

const POLICIES: [(&str, ContextPolicy); 3] = [
    ("continue", ContextPolicy::Continue),
    ("compact", ContextPolicy::Compact),
    ("fresh", ContextPolicy::Fresh),
];

const ID_RULE: &str = "/^[A-Za-z0-9._:-]{1,128}$/";

/// Check a complete envelope identifier, including any application prefix.
pub fn is_id(text: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-');
    (1..=128).contains(&text.len()) && text.chars().all(allowed)
}

fn lookup<T: Clone>(table: &[(&str, T)], text: &str) -> Option<T> {
    table
        .iter()
        .find(|(name, _)| *name == text)
        .map(|(_, v)| v.clone())
}

fn spelling<'a, T: PartialEq>(table: &[(&'a str, T)], value: &T) -> &'a str {
    table
        .iter()
        .find(|(_, v)| v == value)
        .map_or("", |(n, _)| n)
}

fn names<T>(table: &[(&str, T)]) -> String {
    let all: Vec<&str> = table.iter().map(|(n, _)| *n).collect();
    all.join(", ")
}

fn text(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(t) => Some(t),
        _ => None,
    }
}

fn string(object: &BTreeMap<String, JsonValue>, key: &str) -> String {
    let found = object.get(key).and_then(text);
    found.unwrap_or_default().to_string()
}

fn optional(object: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    object.get(key).and_then(text).map(str::to_string)
}

fn refuse(problems: Vec<String>) -> WeftonError {
    let list = problems.into_iter().map(JsonValue::String).collect();
    let details = BTreeMap::from([("problems".to_string(), JsonValue::Array(list))]);
    let held = wefton_foundation::redact::held_value_registry();
    wefton_error(
        ErrorCode::InvalidInput,
        "invalid message envelope",
        &details,
        &held,
    )
}

#[derive(Clone, PartialEq)]
pub struct Envelope {
    pub schema_version: String,
    pub message_id: String,
    pub project_id: String,
    pub from: String,
    pub to: String,
    pub message_type: crate::proto_vocab::MessageType,
    pub body: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    pub idempotency_key: String,
    pub task_id: Option<String>,
    pub thread_id: Option<String>,
    pub correlation_id: Option<String>,
    pub priority: crate::proto_vocab::MessagePriority,
    pub response_required: bool,
    pub context_policy: Option<crate::proto_vocab::ContextPolicy>,
}

#[derive(Clone, PartialEq)]
pub struct EnvelopeInput {
    pub project_id: String,
    pub from: String,
    pub to: String,
    pub message_type: crate::proto_vocab::MessageType,
    pub body: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    pub idempotency_key: String,
    pub task_id: Option<String>,
    pub thread_id: Option<String>,
    pub correlation_id: Option<String>,
    pub priority: Option<crate::proto_vocab::MessagePriority>,
    pub response_required: Option<bool>,
    pub message_id: Option<String>,
    pub context_policy: Option<crate::proto_vocab::ContextPolicy>,
}

pub fn envelope_problems(envelope: &wefton_foundation::core_error::JsonValue) -> Vec<String> {
    let JsonValue::Object(env) = envelope else {
        return vec!["envelope must be an object".to_string()];
    };
    let member = |key: &str| env.get(key).and_then(text).unwrap_or("\u{0}");
    let mut problems = Vec::new();
    if member("schema_version") != SCHEMA_VERSION {
        problems.push(format!("schema_version must be \"{SCHEMA_VERSION}\""));
    }
    for field in ["message_id", "project_id", "from", "to", "idempotency_key"] {
        if !env.get(field).and_then(text).is_some_and(is_id) {
            problems.push(format!("{field} must match {ID_RULE}"));
        }
    }
    if lookup(&TYPES, member("type")).is_none() {
        problems.push(format!("type must be one of {}", names(&TYPES)));
    }
    if lookup(&PRIORITIES, member("priority")).is_none() {
        problems.push(format!("priority must be one of {}", names(&PRIORITIES)));
    }
    if !matches!(env.get("response_required"), Some(JsonValue::Bool(_))) {
        problems.push("response_required must be a boolean".to_string());
    }
    if !matches!(env.get("body"), Some(JsonValue::Object(_))) {
        problems.push("body must be an object".to_string());
    }
    for field in ["task_id", "thread_id", "correlation_id"] {
        if env.get(field).is_some_and(|v| !text(v).is_some_and(is_id)) {
            problems.push(format!("{field} must match {ID_RULE} when present"));
        }
    }
    let policy = env.get("contextPolicy").filter(|v| **v != JsonValue::Null);
    if policy.is_some_and(|v| lookup(&POLICIES, text(v).unwrap_or("\u{0}")).is_none()) {
        problems.push(format!("contextPolicy must be one of {}", names(&POLICIES)));
    }
    problems
}

pub fn assert_valid_envelope(
    envelope: &wefton_foundation::core_error::JsonValue,
) -> Result<crate::proto_envelope::Envelope, wefton_foundation::core_error::WeftonError> {
    let problems = envelope_problems(envelope);
    let JsonValue::Object(env) = envelope else {
        return Err(refuse(problems));
    };
    let parsed = (
        lookup(&TYPES, &string(env, "type")),
        lookup(&PRIORITIES, &string(env, "priority")),
        env.get("body"),
    );
    let (Some(message_type), Some(priority), Some(JsonValue::Object(body))) = parsed else {
        return Err(refuse(problems));
    };
    if !problems.is_empty() {
        return Err(refuse(problems));
    }
    let context = env.get("contextPolicy").and_then(text);
    Ok(Envelope {
        schema_version: string(env, "schema_version"),
        message_id: string(env, "message_id"),
        project_id: string(env, "project_id"),
        from: string(env, "from"),
        to: string(env, "to"),
        message_type,
        body: body.clone(),
        idempotency_key: string(env, "idempotency_key"),
        task_id: optional(env, "task_id"),
        thread_id: optional(env, "thread_id"),
        correlation_id: optional(env, "correlation_id"),
        priority,
        response_required: env.get("response_required") == Some(&JsonValue::Bool(true)),
        context_policy: context.and_then(|t| lookup(&POLICIES, t)),
    })
}

pub fn create_envelope(
    input: crate::proto_envelope::EnvelopeInput,
) -> Result<crate::proto_envelope::Envelope, wefton_foundation::core_error::WeftonError> {
    let message_id = match input.message_id {
        Some(given) => given,
        None => {
            let fresh = wefton_foundation::core_ids::new_id("msg")?;
            wefton_foundation::core_ids::opaque_id_text(&fresh).to_string()
        }
    };
    let correlation_id = input.correlation_id.unwrap_or_else(|| message_id.clone());
    let thread_id = input.thread_id.unwrap_or_else(|| correlation_id.clone());
    let priority = input.priority.unwrap_or(MessagePriority::Normal);
    let word = |t: &str| JsonValue::String(t.to_string());
    let required = input.response_required.unwrap_or(false);
    let mut env = BTreeMap::from([
        ("schema_version".to_string(), word(SCHEMA_VERSION)),
        ("message_id".to_string(), word(&message_id)),
        ("project_id".to_string(), word(&input.project_id)),
        ("thread_id".to_string(), word(&thread_id)),
        ("from".to_string(), word(&input.from)),
        ("to".to_string(), word(&input.to)),
        (
            "type".to_string(),
            word(spelling(&TYPES, &input.message_type)),
        ),
        ("correlation_id".to_string(), word(&correlation_id)),
        ("idempotency_key".to_string(), word(&input.idempotency_key)),
        (
            "priority".to_string(),
            word(spelling(&PRIORITIES, &priority)),
        ),
        ("response_required".to_string(), JsonValue::Bool(required)),
        ("body".to_string(), JsonValue::Object(input.body)),
    ]);
    if let Some(task_id) = &input.task_id {
        env.insert("task_id".to_string(), word(task_id));
    }
    let policy = input.context_policy.as_ref();
    let policy_json = policy.map_or(JsonValue::Null, |p| word(spelling(&POLICIES, p)));
    env.insert("contextPolicy".to_string(), policy_json);
    assert_valid_envelope(&JsonValue::Object(env))
}

impl std::fmt::Debug for Envelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Envelope")
            .field("schema_version", &self.schema_version)
            .field("message_id", &self.message_id)
            .field("project_id", &self.project_id)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("message_type", &self.message_type)
            .field("body", &format_args!("<redacted>"))
            .field("idempotency_key", &self.idempotency_key)
            .field("task_id", &self.task_id)
            .field("thread_id", &self.thread_id)
            .field("correlation_id", &self.correlation_id)
            .field("priority", &self.priority)
            .field("response_required", &self.response_required)
            .field("context_policy", &self.context_policy)
            .finish()
    }
}

impl std::fmt::Debug for EnvelopeInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvelopeInput")
            .field("project_id", &self.project_id)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("message_type", &self.message_type)
            .field("body", &format_args!("<redacted>"))
            .field("idempotency_key", &self.idempotency_key)
            .field("task_id", &self.task_id)
            .field("thread_id", &self.thread_id)
            .field("correlation_id", &self.correlation_id)
            .field("priority", &self.priority)
            .field("response_required", &self.response_required)
            .field("message_id", &self.message_id)
            .field("context_policy", &self.context_policy)
            .finish()
    }
}
