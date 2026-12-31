use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_session_rules::context::{
    ContextDecision, ContextDecisionReason, ContextRequest, PriorContext,
};
use wefton_state_ports::store::{DurableCommit, InsertRecord, StatePorts, StoredRecord};

/// Fixed collection holding one opaque JSON blob per agent id for context state.
pub const CONTEXT_STATE_COLLECTION: &str = "context-state";

const WRITE_RETRIES: usize = 8;
const MAX_AGENT_ID_LEN: usize = 256;

const FIELD_TASK: &str = "priorTaskId";
const FIELD_TURNS: &str = "priorTurnCount";
const FIELD_CLOSED: &str = "priorTopicClosed";
const FIELD_EXPLICIT: &str = "explicitPolicy";

fn current_lang(env: &dyn Fn(&str) -> Option<String>) -> String {
    if let Some(value) = env("WEFTON_LANG") {
        match value.trim() {
            "zh-TW" => return "zh-TW".to_owned(),
            "en" => return "en".to_owned(),
            _ => {}
        }
    }
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| env(name))
        .find(|value| !value.trim().is_empty());
    if matches!(
        locale,
        Some(value)
            if ["zh_TW", "zh-TW", "zh_Hant"]
                .iter()
                .any(|prefix| value.trim().starts_with(prefix))
    ) {
        return "zh-TW".to_owned();
    }
    "en".to_owned()
}

fn pick(env: &dyn Fn(&str) -> Option<String>, en: &str, zh: &str) -> String {
    pick_in(&current_lang(env), en, zh)
}

/// Language-selected text for an explicit language tag.
pub fn pick_in(lang: &str, en: &str, zh: &str) -> String {
    match lang.trim() {
        "zh-TW" => zh.to_owned(),
        _ => en.to_owned(),
    }
}

fn error(
    env: &dyn Fn(&str) -> Option<String>,
    code: ErrorCode,
    en: &str,
    zh: &str,
    reason: &str,
) -> WeftonError {
    WeftonError {
        code,
        message: pick(env, en, zh),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn store_unavailable(env: &dyn Fn(&str) -> Option<String>, cause: &WeftonError) -> WeftonError {
    let mut details = BTreeMap::from([(
        "reason".into(),
        JsonValue::String("context_store_unavailable".into()),
    )]);
    details.insert(
        "store_code".into(),
        JsonValue::String(format!("{:?}", cause.code)),
    );
    WeftonError {
        code: ErrorCode::Unsupported,
        message: pick(
            env,
            "context state store is unavailable",
            "上下文狀態存放區無法使用",
        ),
        details,
    }
}

/// Stable reason code for a context decision reason.
pub fn decision_reason_code(reason: &ContextDecisionReason) -> &'static str {
    match reason {
        ContextDecisionReason::ReviewerFresh => "reviewer-fresh",
        ContextDecisionReason::Explicit => "explicit",
        ContextDecisionReason::SameTask => "same-task",
        ContextDecisionReason::NewTask => "new-task",
        ContextDecisionReason::Dispatcher => "dispatcher",
        ContextDecisionReason::DefaultContinue => "default-continue",
    }
}

/// CLI spelling of a context policy.
pub fn policy_text(policy: &wefton_contracts::proto_vocab::ContextPolicy) -> &'static str {
    use wefton_contracts::proto_vocab::ContextPolicy;
    match policy {
        ContextPolicy::Continue => "continue",
        ContextPolicy::Compact => "compact",
        ContextPolicy::Fresh => "fresh",
    }
}

/// Parse a CLI `--context` value. Never logs the input beyond the fixed message.
pub fn parse_policy_text(
    value: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<wefton_contracts::proto_vocab::ContextPolicy, WeftonError> {
    use wefton_contracts::proto_vocab::ContextPolicy;
    match value {
        "continue" => Ok(ContextPolicy::Continue),
        "compact" => Ok(ContextPolicy::Compact),
        "fresh" => Ok(ContextPolicy::Fresh),
        _ => Err(error(
            env,
            ErrorCode::InvalidInput,
            "--context must be one of continue, compact, fresh",
            "--context 必須是 continue、compact 或 fresh 其中之一",
            "context_policy_invalid",
        )),
    }
}

fn checked_agent_id<'a>(
    agent_id: &'a str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<&'a str, WeftonError> {
    let valid = !agent_id.is_empty()
        && agent_id.len() <= MAX_AGENT_ID_LEN
        && !agent_id.bytes().any(|byte| byte < 0x20 || byte == 0x7f);
    if valid {
        Ok(agent_id)
    } else {
        Err(error(
            env,
            ErrorCode::InvalidInput,
            "invalid agent id for context state",
            "用於上下文狀態的代理 ID 無效",
            "context_agent_invalid",
        ))
    }
}

fn default_prior() -> PriorContext {
    PriorContext {
        task_id: None,
        turn_count: 0,
        topic_closed: false,
    }
}

fn encode_state(
    prior: &PriorContext,
    explicit: Option<&wefton_contracts::proto_vocab::ContextPolicy>,
) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    fields.insert(
        FIELD_TASK.into(),
        prior
            .task_id
            .as_deref()
            .map_or(JsonValue::Null, |task| JsonValue::String(task.to_owned())),
    );
    fields.insert(
        FIELD_TURNS.into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            prior.turn_count,
        )),
    );
    fields.insert(FIELD_CLOSED.into(), JsonValue::Bool(prior.topic_closed));
    fields.insert(
        FIELD_EXPLICIT.into(),
        explicit.map_or(JsonValue::Null, |policy| {
            JsonValue::String(policy_text(policy).to_owned())
        }),
    );
    fields
}

fn corrupt(env: &dyn Fn(&str) -> Option<String>) -> WeftonError {
    error(
        env,
        ErrorCode::IntegrityFailure,
        "context state record is corrupt",
        "上下文狀態記錄已損毀",
        "context_state_corrupt",
    )
}

fn decode_state(
    fields: &BTreeMap<String, JsonValue>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<
    (
        PriorContext,
        Option<wefton_contracts::proto_vocab::ContextPolicy>,
    ),
    WeftonError,
> {
    let task_id = match fields.get(FIELD_TASK) {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(task)) => Some(task.clone()),
        Some(_) => return Err(corrupt(env)),
    };
    let turn_count = match fields.get(FIELD_TURNS) {
        None => 0,
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(turns))) => {
            *turns
        }
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(turns))) => {
            u64::try_from(*turns).map_err(|_| corrupt(env))?
        }
        Some(_) => return Err(corrupt(env)),
    };
    let topic_closed = match fields.get(FIELD_CLOSED) {
        None => false,
        Some(JsonValue::Bool(closed)) => *closed,
        Some(_) => return Err(corrupt(env)),
    };
    let explicit = match fields.get(FIELD_EXPLICIT) {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(text)) => {
            Some(parse_policy_text(text, env).map_err(|_| corrupt(env))?)
        }
        Some(_) => return Err(corrupt(env)),
    };
    Ok((
        PriorContext {
            task_id,
            turn_count,
            topic_closed,
        },
        explicit,
    ))
}

fn read_blob(
    state: &dyn StatePorts,
    agent_id: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<StoredRecord>, WeftonError> {
    let agent = checked_agent_id(agent_id, env)?;
    state
        .store()
        .get(CONTEXT_STATE_COLLECTION, agent)
        .map_err(|cause| store_unavailable(env, &cause))
}

fn write_blob(
    state: &dyn StatePorts,
    agent_id: &str,
    prior: Option<&PriorContext>,
    explicit: Option<Option<&wefton_contracts::proto_vocab::ContextPolicy>>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(), WeftonError> {
    let agent = checked_agent_id(agent_id, env)?;
    let store = state.store();
    for _ in 0..WRITE_RETRIES {
        let current = store
            .get(CONTEXT_STATE_COLLECTION, agent)
            .map_err(|cause| store_unavailable(env, &cause))?;
        match current {
            None => {
                if prior.is_none() && explicit == Some(None) {
                    return Ok(());
                }
                let (prior_ref, explicit_ref) = match (prior, explicit) {
                    (Some(prior), Some(explicit)) => (prior.clone(), explicit),
                    (Some(prior), None) => (prior.clone(), None),
                    (None, Some(explicit)) => (default_prior(), explicit),
                    (None, None) => (default_prior(), None),
                };
                let record = InsertRecord {
                    id: agent.to_owned(),
                    fields: encode_state(&prior_ref, explicit_ref),
                };
                match store.insert(CONTEXT_STATE_COLLECTION, &record) {
                    Ok(_commit) => return Ok(()),
                    Err(cause) if matches!(cause.code, ErrorCode::Conflict) => continue,
                    Err(cause) => return Err(store_unavailable(env, &cause)),
                }
            }
            Some(record) => {
                let (kept_prior, kept_explicit) = decode_state(&record.fields, env)?;
                let next_prior = prior.map_or(kept_prior, Clone::clone);
                let next_explicit = explicit.unwrap_or(kept_explicit.as_ref());
                let fields = encode_state(&next_prior, next_explicit);
                let mut fields = Some(fields);
                let result: Result<DurableCommit<StoredRecord>, WeftonError> = store.update(
                    CONTEXT_STATE_COLLECTION,
                    agent,
                    Some(record.version),
                    &mut |stored| {
                        if let Some(next) = fields.take() {
                            stored.fields = next;
                        }
                        Ok(None)
                    },
                );
                match result {
                    Ok(_commit) => return Ok(()),
                    Err(cause)
                        if matches!(cause.code, ErrorCode::Conflict | ErrorCode::NotFound) =>
                    {
                        continue;
                    }
                    Err(cause) => return Err(store_unavailable(env, &cause)),
                }
            }
        }
    }
    Err(error(
        env,
        ErrorCode::Conflict,
        "context state update conflicted",
        "上下文狀態更新發生衝突",
        "context_state_conflict",
    ))
}

pub fn context_decision(request: &ContextRequest) -> Result<ContextDecision, WeftonError> {
    Ok(wefton_session_rules::context::context_decision(request))
}

pub fn context_state_collection() -> Result<String, WeftonError> {
    Ok(CONTEXT_STATE_COLLECTION.to_string())
}

pub fn read_context_state(
    state: &dyn StatePorts,
    agent_id: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<PriorContext, WeftonError> {
    match read_blob(state, agent_id, env)? {
        None => Ok(default_prior()),
        Some(record) => decode_state(&record.fields, env).map(|(prior, _)| prior),
    }
}

pub fn write_context_state(
    state: &dyn StatePorts,
    agent_id: &str,
    context: &PriorContext,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(), WeftonError> {
    write_blob(state, agent_id, Some(context), None, env)
}

/// Stored explicit policy override for an agent, if any.
pub fn read_explicit_policy(
    state: &dyn StatePorts,
    agent_id: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<wefton_contracts::proto_vocab::ContextPolicy>, WeftonError> {
    match read_blob(state, agent_id, env)? {
        None => Ok(None),
        Some(record) => decode_state(&record.fields, env).map(|(_, explicit)| explicit),
    }
}

/// Persist (`Some`) or remove (`None`) the explicit policy override for an agent.
/// Prior turns are preserved.
pub fn write_explicit_policy(
    state: &dyn StatePorts,
    agent_id: &str,
    policy: Option<&wefton_contracts::proto_vocab::ContextPolicy>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(), WeftonError> {
    write_blob(state, agent_id, None, Some(policy), env)
}
