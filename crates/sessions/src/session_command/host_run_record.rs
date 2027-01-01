use std::collections::BTreeMap;
use wefton_contracts::platform_records::{BackendSpawnRequest, StartedTree};
use wefton_contracts::platform_tree_records::{AssignmentStatus, TreeCloseMode, WorkIdentity};
use wefton_contracts::turn_contract::{
    CleanupStatus, CloseResult, TurnEvent, TurnEventKind, TurnResult, TurnStatus,
};
use wefton_foundation::core_error::{
    ErrorCode, JsonNumber, JsonValue, WeftonError, canonical_body_digest,
};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

pub const COLLECTION: &str = wefton_feature_ports::launch_judge::RUN_RECORDS;
pub(super) const REPLY_DELIVERY: &str = "reply-delivery";

/// What one provider really served in a recorded turn: which provider
/// and model, how many requests went to it, and their tokens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedProviderUsage {
    pub provider: String,
    pub model: String,
    /// The local day its requests were booked on, as a day number.
    pub day: Option<u64>,
    pub requests: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    /// How many of these tokens are an estimate.
    pub estimated_tokens: u64,
    /// Reported by the provider, in billionths of its unit.
    pub cost: Option<u64>,
}

/// Token usage the runtime reported with its own turn-end data, if any.
/// Every transport that reports no per-turn token counters passes `None`;
/// the row then keeps null counters with an explicit unknown reason (the
/// row's own `runtimeId` names the runtime) instead of a zero. Structured-CLI
/// runtimes report counters when their declared usage payload carries them;
/// Codex usage updates are scoped to the turn by the transport.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedTurnUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub source: Option<String>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub requests: Option<u64>,
    pub model: Option<String>,
    pub providers: Vec<RecordedProviderUsage>,
}

/// Most provider entries one turn row keeps: bounded, like every list.
const MAX_PROVIDERS_PER_TURN: usize = 8;

fn provider_entry(served: &RecordedProviderUsage) -> JsonValue {
    let capped = |text: &str| text.chars().take(128).collect::<String>();
    let count = |seen: Option<u64>| {
        seen.map_or(JsonValue::Null, |seen| {
            JsonValue::Number(JsonNumber::Unsigned(seen))
        })
    };
    JsonValue::Object(
        [
            (
                "provider".to_string(),
                JsonValue::String(capped(&served.provider)),
            ),
            (
                "model".to_string(),
                JsonValue::String(capped(&served.model)),
            ),
            (
                "requests".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(served.requests)),
            ),
            ("tokensIn".to_string(), count(served.input_tokens)),
            ("tokensOut".to_string(), count(served.output_tokens)),
            (
                "tokensCacheRead".to_string(),
                count(served.cache_read_tokens),
            ),
            (
                "tokensCacheWrite".to_string(),
                count(served.cache_write_tokens),
            ),
            (
                "tokensEstimated".to_string(),
                count(Some(served.estimated_tokens)),
            ),
            ("cost".to_string(), count(served.cost)),
            ("day".to_string(), count(served.day)),
        ]
        .into(),
    )
}

/// The lines a turn row keeps: past the cap the rest of each day is one line,
/// so that a day's lines still add up to what the day counted.
fn bounded_providers(all: &[RecordedProviderUsage]) -> Vec<RecordedProviderUsage> {
    let (kept, rest) = all.split_at(all.len().min(MAX_PROVIDERS_PER_TURN));
    let mut kept = kept.to_vec();
    let sum = |left: Option<u64>, right: Option<u64>| match (left, right) {
        (Some(left), Some(right)) => Some(left.saturating_add(right)),
        (left, right) => left.or(right),
    };
    for more in rest {
        let at = kept[MAX_PROVIDERS_PER_TURN..]
            .iter()
            .position(|line| line.day == more.day);
        match at {
            None => kept.push(RecordedProviderUsage {
                provider: "others".to_string(),
                model: "others".to_string(),
                ..more.clone()
            }),
            Some(at) => {
                let line = &mut kept[MAX_PROVIDERS_PER_TURN + at];
                line.requests += more.requests;
                line.input_tokens = sum(line.input_tokens, more.input_tokens);
                line.output_tokens = sum(line.output_tokens, more.output_tokens);
                line.cache_read_tokens = sum(line.cache_read_tokens, more.cache_read_tokens);
                line.cache_write_tokens = sum(line.cache_write_tokens, more.cache_write_tokens);
                line.estimated_tokens += more.estimated_tokens;
                line.cost = sum(line.cost, more.cost);
            }
        }
    }
    kept
}

/// Stored when a turn-end record carries no token usage from the runtime.
pub const TOKENS_REASON_NOT_REPORTED: &str = "runtime_did_not_report_tokens";

const MAX_STRING: usize = 256;
const MAX_REASON: usize = 64;
const MAX_TASK_IDS: usize = 16;
const MAX_MESSAGE_IDS: usize = 16;
const MAX_ATTEMPTS_PER_SESSION: usize = 8;
const MAX_ROW_BYTES: usize = 4000;
const HARD_MAX_ROW_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAction {
    Open,
    Resume,
}

impl OpenAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open_runtime",
            Self::Resume => "resume_runtime",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosePhase {
    EndOfRun,
    AbandonedLaunch,
}

impl ClosePhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::EndOfRun => "end_of_run",
            Self::AbandonedLaunch => "abandoned_launch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenResult {
    Absent,
    Refused,
    Started,
    Owned,
    Unverified,
}

impl OpenResult {
    fn as_str(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Refused => "refused",
            Self::Started => "started",
            Self::Owned => "owned",
            Self::Unverified => "unverified",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RpcResult {
    Completed,
    TimedOut,
    Cancelled,
    Failed,
    Error,
}

impl RpcResult {
    fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Error => "error",
        }
    }
}

#[derive(Debug)]
pub enum RecordFailure {
    Rows(Vec<&'static str>),
    WriteRefused(Box<WeftonError>),
}

impl RecordFailure {
    fn row(kind: &'static str, error: WeftonError) -> Self {
        if wefton_foundation::core_error::is_schema_write_refusal(&error) {
            Self::WriteRefused(Box::new(error))
        } else {
            Self::Rows(vec![kind])
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunIds {
    pub runtime_labels: BTreeMap<String, JsonValue>,
    pub project_id: String,
    pub agent_id: String,
    pub run_id: String,
    pub session_id: String,
    pub attempt_id: String,
    pub runtime_id: String,
    pub account_label: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub task_ids: Vec<String>,
}

impl RunIds {
    pub fn from_work(work: &WorkIdentity) -> Self {
        Self {
            runtime_labels: Default::default(),
            project_id: work.project_id.clone(),
            agent_id: work.agent_id.clone(),
            run_id: work.run_id.clone(),
            session_id: work.session_id.clone(),
            attempt_id: work.attempt_id.clone(),
            runtime_id: work.runtime_id.clone(),
            account_label: None,
            model: None,
            effort: None,
            task_ids: work.task_ids.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EventCounts {
    pub(super) runtime_labels: BTreeMap<String, JsonValue>,
    pub pack_layers: Option<wefton_session_rules::role_context::layers::PackLayerBytes>,
    pub text: u64,
    pub tool_start: u64,
    pub tool_end: u64,
    pub(super) saw_tool: bool,
    pub progress: u64,
    pub terminal: u64,
    pub other: u64,
    pub(super) last_rpc_method: Option<String>,
    pub(super) last_rpc_error: Option<String>,
    pub(super) running_processes: Vec<String>,
    pub(super) last_tool: Option<(String, u64)>,
    pub(super) start_head: Option<String>,
    /// Set when a time limit ended the turn.
    pub(super) limit: Option<super::turn_limit::LimitEnd>,
}

impl EventCounts {
    pub(super) fn no_review_work(&self) -> bool {
        self.tool_start == 0 && self.tool_end == 0 && self.running_processes.is_empty()
    }

    pub fn observe(&mut self, event: &TurnEvent) {
        let slot = match &event.event {
            TurnEventKind::Text { .. } => &mut self.text,
            TurnEventKind::ToolStart { .. } => &mut self.tool_start,
            TurnEventKind::ToolEnd { .. } => &mut self.tool_end,
            TurnEventKind::Progress { detail } => {
                if let JsonValue::Object(fields) = detail
                    && let Some(JsonValue::Object(update)) = fields.get("update")
                    && matches!(update.get("sessionUpdate"), Some(JsonValue::String(kind))
                        if matches!(kind.as_str(), "tool_call" | "tool_call_update"))
                {
                    self.saw_tool = true;
                }
                if let JsonValue::Object(fields) = detail
                    && matches!(fields.get("kind"), Some(JsonValue::String(value)) if value == "running_processes")
                    && let Some(JsonValue::Array(names)) = fields.get("names")
                {
                    self.running_processes = names
                        .iter()
                        .filter_map(|name| match name {
                            JsonValue::String(name)
                                if !name.is_empty() && !name.chars().any(char::is_control) =>
                            {
                                Some(name.chars().take(32).collect())
                            }
                            _ => None,
                        })
                        .take(6)
                        .collect();
                }
                if let JsonValue::Object(fields) = detail
                    && matches!(fields.get("kind"), Some(JsonValue::String(value)) if value == "native_rpc_terminal")
                    && matches!(fields.get("method"), Some(JsonValue::String(value)) if value == "turn/completed")
                {
                    self.last_rpc_method = Some("turn/completed".into());
                    self.last_rpc_error = match fields.get("error_message") {
                        Some(JsonValue::String(message)) => {
                            Some(wefton_foundation::runtime_diag::turn_reason(message))
                        }
                        _ => None,
                    };
                }
                &mut self.progress
            }
            TurnEventKind::Completed { .. } | TurnEventKind::Failed { .. } => &mut self.terminal,
            _ => &mut self.other,
        };
        *slot = slot.saturating_add(1);
    }
    fn to_json(&self) -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            ("text".into(), unsigned(self.text)),
            ("toolStart".into(), unsigned(self.tool_start)),
            ("toolEnd".into(), unsigned(self.tool_end)),
            ("progress".into(), unsigned(self.progress)),
            ("terminal".into(), unsigned(self.terminal)),
            ("other".into(), unsigned(self.other)),
        ]))
    }
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn clip(value: &str) -> String {
    value.chars().take(MAX_STRING).collect()
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(clip(value))
}

fn code(value: &str) -> String {
    let valid = !value.is_empty()
        && value.chars().count() <= MAX_REASON
        && value
            .chars()
            .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '.' | ':' | '-'));
    if valid {
        value.into()
    } else {
        "unspecified".into()
    }
}

fn row_id(ids: &RunIds, kind: &str) -> String {
    row_key(&ids.session_id, &ids.attempt_id, kind)
}

fn row_key(session_id: &str, attempt_id: &str, kind: &str) -> String {
    format!(
        "r-{}-{}-{kind}",
        wefton_foundation::sha256_hex(session_id.as_bytes()),
        wefton_foundation::sha256_hex(attempt_id.as_bytes())
    )
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) const WINDOWS_TERMINAL: &str = "windows-terminal";

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn record_windows_terminal(
    store: &dyn StorePort,
    ids: &RunIds,
    at: &str,
    evidence: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let mut fields = common(ids, WINDOWS_TERMINAL, at, "settle", "completed", "none");
    fields.extend(evidence);
    write_row(store, ids, WINDOWS_TERMINAL, fields).map_err(|error| {
        if wefton_foundation::core_error::is_schema_write_refusal(&error) {
            return error;
        }
        super::turn_context_error(
            ErrorCode::IntegrityFailure,
            "windows_session_terminal_record_failed",
        )
    })
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn read_windows_terminal(
    store: &dyn StorePort,
    session: &str,
    attempt: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    store.get(COLLECTION, &row_key(session, attempt, WINDOWS_TERMINAL))
}

fn error_reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => code(reason),
        _ => format!("{:?}", error.code).to_lowercase(),
    }
}

pub(super) fn record_reply_delivery_failure(
    store: &dyn StorePort,
    ids: &RunIds,
    at: &str,
    turn_id: &str,
) -> Result<(), RecordFailure> {
    write_row(
        store,
        ids,
        REPLY_DELIVERY,
        delivery_failure(ids, at, turn_id).fields,
    )
    .map_err(|error| RecordFailure::row(REPLY_DELIVERY, error))
}

fn delivery_failure(ids: &RunIds, at: &str, turn_id: &str) -> InsertRecord {
    let mut fields = common(
        ids,
        REPLY_DELIVERY,
        at,
        "settle_reply",
        "failed",
        "reply_delivery_failed",
    );
    fields.insert("turnId".into(), text(turn_id));
    InsertRecord {
        id: row_id(ids, REPLY_DELIVERY),
        fields,
    }
}

pub(super) fn undeliverable_turn(
    ids: &RunIds,
    at: &str,
    turn_id: &str,
) -> Result<wefton_state_ports::store::AuditedChange, WeftonError> {
    let mut record = delivery_failure(ids, at, turn_id);
    bound_row(&mut record.fields)?;
    Ok(wefton_state_ports::store::AuditedChange::Insert {
        collection: COLLECTION.to_owned(),
        record,
    })
}

fn lower_debug(value: &impl std::fmt::Debug) -> String {
    format!("{value:?}").to_lowercase()
}

fn common(
    ids: &RunIds,
    kind: &str,
    at: &str,
    action: &str,
    result: &str,
    reason: &str,
) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::from([
        ("kind".into(), text(kind)),
        ("projectId".into(), text(&ids.project_id)),
        ("agentId".into(), text(&ids.agent_id)),
        ("runId".into(), text(&ids.run_id)),
        ("sessionId".into(), text(&ids.session_id)),
        ("attemptId".into(), text(&ids.attempt_id)),
        ("runtimeId".into(), text(&ids.runtime_id)),
        (
            "model".into(),
            ids.model
                .clone()
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null),
        ),
        (
            "effort".into(),
            ids.effort
                .clone()
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null),
        ),
        (
            "taskIds".into(),
            JsonValue::Array(
                ids.task_ids
                    .iter()
                    .take(MAX_TASK_IDS)
                    .map(|id| text(id))
                    .collect(),
            ),
        ),
        (
            "taskId".into(),
            ids.task_ids.first().map_or(JsonValue::Null, |id| text(id)),
        ),
        ("at".into(), text(at)),
        ("action".into(), text(action)),
        ("result".into(), text(result)),
        ("reason".into(), JsonValue::String(code(reason))),
    ]);
    for key in [
        "runtime_tier",
        "runtime_admission",
        "warning_en",
        "warning_zh_tw",
    ] {
        if let Some(value) = ids.runtime_labels.get(key) {
            fields.insert(key.into(), value.clone());
        }
    }
    if ids.task_ids.len() > MAX_TASK_IDS {
        mark_truncated(&mut fields, "taskIdsTotal", ids.task_ids.len());
    }
    fields
}

fn mark_truncated(fields: &mut BTreeMap<String, JsonValue>, total_key: &str, total: usize) {
    fields.insert("truncated".into(), JsonValue::Bool(true));
    fields
        .entry(total_key.to_string())
        .or_insert_with(|| unsigned(total as u64));
}

fn string_len(value: &str) -> usize {
    serde_json::to_string(value).map_or(value.len() * 6 + 2, |json| json.len())
}

fn json_len(value: &JsonValue) -> usize {
    match value {
        JsonValue::Null => 4,
        JsonValue::Bool(_) => 5,
        JsonValue::Number(_) => 24,
        JsonValue::String(s) => string_len(s),
        JsonValue::Array(items) => {
            2 + items.iter().map(json_len).sum::<usize>() + items.len().saturating_sub(1)
        }
        JsonValue::Object(map) => {
            2 + map
                .iter()
                .map(|(k, v)| string_len(k) + 1 + json_len(v))
                .sum::<usize>()
                + map.len().saturating_sub(1)
        }
    }
}

fn fields_len(fields: &BTreeMap<String, JsonValue>) -> usize {
    2 + fields
        .iter()
        .map(|(k, v)| string_len(k) + 1 + json_len(v))
        .sum::<usize>()
        + fields.len().saturating_sub(1)
}

fn row_bytes(fields: &BTreeMap<String, JsonValue>) -> usize {
    canonical_body_digest(&JsonValue::Object(fields.clone()))
        .map_or_else(|_| fields_len(fields), |(bytes, _)| bytes.len())
}

fn shorten_strings(value: &mut JsonValue, max: usize) {
    match value {
        JsonValue::String(s) => *s = s.chars().take(max).collect(),
        JsonValue::Array(items) => items.iter_mut().for_each(|item| shorten_strings(item, max)),
        JsonValue::Object(map) => map.values_mut().for_each(|item| shorten_strings(item, max)),
        _ => {}
    }
}

fn find_longest_string_in_value(value: &mut JsonValue) -> Option<(&mut String, usize)> {
    match value {
        JsonValue::String(s) if !s.is_empty() => {
            let len = string_len(s);
            Some((s, len))
        }
        JsonValue::Array(items) => items
            .iter_mut()
            .filter_map(find_longest_string_in_value)
            .max_by_key(|(_, len)| *len),
        JsonValue::Object(map) => map
            .values_mut()
            .filter_map(find_longest_string_in_value)
            .max_by_key(|(_, len)| *len),
        _ => None,
    }
}

fn pool_identity_field(key: &str) -> bool {
    matches!(
        key,
        "agentId" | "runtimeId" | "accountLabel" | "action" | "at" | "tokensModel"
    )
}

fn longest_string_mut(fields: &mut BTreeMap<String, JsonValue>) -> Option<(&mut String, usize)> {
    fields
        .iter_mut()
        .filter(|(k, _)| {
            !matches!(k.as_str(), "kind" | "model" | "effort") && !pool_identity_field(k)
        })
        .filter_map(|(_, v)| find_longest_string_in_value(v))
        .max_by_key(|(_, len)| *len)
}

fn shrink_strings_to_budget(fields: &mut BTreeMap<String, JsonValue>) {
    loop {
        let current = row_bytes(fields);
        if current <= MAX_ROW_BYTES {
            break;
        }
        let excess = current - MAX_ROW_BYTES;
        let Some((s, _)) = longest_string_mut(fields) else {
            break;
        };
        let char_count = s.chars().count();
        if char_count == 0 {
            break;
        }
        let drop_chars = (excess / 6).max(1).min(char_count);
        let keep_chars = char_count - drop_chars;
        if let Some((byte_idx, _)) = s.char_indices().nth(keep_chars) {
            s.truncate(byte_idx);
        }
    }
}

fn bound_row(fields: &mut BTreeMap<String, JsonValue>) -> Result<(), WeftonError> {
    if row_bytes(fields) <= MAX_ROW_BYTES {
        return Ok(());
    }
    for (list, total_key) in [
        ("taskIds", "taskIdsTotal"),
        ("requestMessageIds", "requestMessageIdsTotal"),
    ] {
        if let Some(JsonValue::Array(items)) = fields.get(list) {
            let total = items.len();
            mark_truncated(fields, total_key, total);
        }
    }
    fields.insert("truncated".into(), JsonValue::Bool(true));
    fields
        .iter_mut()
        .filter(|(key, _)| !matches!(key.as_str(), "model" | "effort") && !pool_identity_field(key))
        .for_each(|(_, value)| shorten_strings(value, 96));
    while row_bytes(fields) > MAX_ROW_BYTES {
        let longest = fields
            .iter_mut()
            .filter_map(|(_, value)| match value {
                JsonValue::Array(items) if !items.is_empty() => Some(items),
                _ => None,
            })
            .max_by_key(|items| items.len());
        match longest {
            Some(items) => {
                items.pop();
            }
            None => break,
        }
    }
    shrink_strings_to_budget(fields);
    if row_bytes(fields) > HARD_MAX_ROW_BYTES {
        let mut minimal = BTreeMap::new();
        for key in [
            "kind",
            "projectId",
            "agentId",
            "runId",
            "sessionId",
            "attemptId",
            "runtimeId",
            "accountLabel",
            "action",
            "at",
            "tokensModel",
            "model",
            "effort",
        ] {
            if let Some(value) = fields.get(key).cloned() {
                minimal.insert(key.into(), value);
            }
        }
        minimal.insert("truncated".into(), JsonValue::Bool(true));
        shrink_strings_to_budget(&mut minimal);
        *fields = minimal;
        if row_bytes(fields) > HARD_MAX_ROW_BYTES {
            return Err(WeftonError {
                code: ErrorCode::LimitExceeded,
                message: "host run record exceeds maximum row size".into(),
                details: BTreeMap::new(),
            });
        }
    }
    Ok(())
}

fn field_string<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn upsert(
    store: &dyn StorePort,
    id: &str,
    mut fields: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    bound_row(&mut fields)?;
    let mut last = None;
    // The run and a stop of it write the same rows.
    for _ in 0..8 {
        match store.get(COLLECTION, id)? {
            Some(existing) => {
                let replacement = StoredRecord {
                    id: id.into(),
                    version: existing.version,
                    fields: fields.clone(),
                };
                match store.update(COLLECTION, id, Some(existing.version), &mut |_| {
                    Ok(Some(replacement.clone()))
                }) {
                    Ok(_) => return Ok(()),
                    Err(error) if error.code == ErrorCode::Conflict => last = Some(error),
                    Err(error) => return Err(error),
                }
            }
            None => match store.insert(
                COLLECTION,
                &InsertRecord {
                    id: id.into(),
                    fields: fields.clone(),
                },
            ) {
                Ok(_) => return Ok(()),
                Err(error) if error.code == ErrorCode::Conflict => last = Some(error),
                Err(error) => return Err(error),
            },
        }
    }
    Err(last.unwrap_or_else(|| WeftonError {
        code: ErrorCode::Conflict,
        message: "run record write conflicted".into(),
        details: BTreeMap::new(),
    }))
}

fn enforce_retention(store: &dyn StorePort, session_id: &str) {
    let session = clip(session_id);
    let Ok(rows) = store.list(COLLECTION, &|row| {
        field_string(row, "sessionId") == Some(session.as_str())
    }) else {
        return;
    };
    let mut attempts: BTreeMap<String, (String, Vec<&StoredRecord>)> = BTreeMap::new();
    for row in &rows {
        let attempt = field_string(row, "attemptId")
            .unwrap_or_default()
            .to_string();
        let at = field_string(row, "at").unwrap_or_default().to_string();
        let entry = attempts
            .entry(attempt)
            .or_insert_with(|| (String::new(), Vec::new()));
        if at > entry.0 {
            entry.0 = at;
        }
        entry.1.push(row);
    }
    if attempts.len() <= MAX_ATTEMPTS_PER_SESSION {
        return;
    }
    let mut ordered: Vec<(&String, &(String, Vec<&StoredRecord>))> = attempts.iter().collect();
    ordered.sort_by(|a, b| (&b.1.0, b.0).cmp(&(&a.1.0, a.0)));
    for (_, (_, doomed)) in ordered.into_iter().skip(MAX_ATTEMPTS_PER_SESSION) {
        for row in doomed {
            let _ = store.delete(COLLECTION, &row.id, Some(row.version));
        }
    }
}

fn write_row(
    store: &dyn StorePort,
    ids: &RunIds,
    kind: &'static str,
    fields: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    upsert(store, &row_id(ids, kind), fields)?;
    enforce_retention(store, &ids.session_id);
    Ok(())
}

fn finish(failed: Vec<&'static str>) -> Result<(), RecordFailure> {
    if failed.is_empty() {
        Ok(())
    } else {
        Err(RecordFailure::Rows(failed))
    }
}

pub fn report_failure(result: Result<(), RecordFailure>) {
    match result {
        Ok(()) => {}
        Err(RecordFailure::Rows(kinds)) => {
            for kind in kinds {
                wefton_foundation::eprintln_clean!("run_record_write_failed: {kind}");
            }
        }
        Err(RecordFailure::WriteRefused(error)) => {
            wefton_foundation::eprintln_clean!(
                "{}",
                wefton_foundation::redact::scrub_secrets(
                    &error.message,
                    &wefton_foundation::redact::held_value_registry(),
                )
            );
        }
    }
}

#[path = "host_turn_records.rs"]
mod host_turn_records;
use host_turn_records::cleanup_name;
pub(super) use host_turn_records::record_turn_with_intent;
pub use host_turn_records::{record_open, record_turn, record_turn_at};

/// Whether this tree is a process group whose end nobody has proven yet.
fn awaits_group_proof(tree: &StoredRecord) -> bool {
    field_string(tree, "assignmentStatus") == Some(AssignmentStatus::NotApplicable.as_str())
        && field_string(tree, "supervisionMechanism") == Some("processgroup")
        && field_string(tree, "result") == Some("unverified")
        && field_string(tree, "treeId").is_some_and(|id| {
            id.starts_with("process-group:") && field_string(tree, "supervisionRef") == Some(id)
        })
}

/// A stop and the run it stops both prove the same end, at the same moment:
/// whoever comes second reads the row again, finds the proof of the same tree
/// written and is content. Anything else that changed the row stays an error.
fn record_process_group_proof(
    store: &dyn StorePort,
    ids: &RunIds,
    closed: &CloseResult,
    tree: &StoredRecord,
    at: &str,
) -> Result<(), WeftonError> {
    if closed.cleanup != CleanupStatus::VerifiedStopped || !awaits_group_proof(tree) {
        return Ok(());
    }
    let isolation = store.get(COLLECTION, &row_id(ids, "isolation"))?;
    if !isolation.as_ref().is_some_and(|row| {
        field_string(row, "result") == Some("started")
            && field_string(row, "runtimeSessionId") == Some(closed.runtime_session_id.as_str())
    }) {
        return Ok(());
    }
    let mut seen = tree.clone();
    let mut last = None;
    for _ in 0..8 {
        let written = store.update(COLLECTION, &seen.id, Some(seen.version), &mut |row| {
            row.fields.insert("result".into(), text("owned"));
            row.fields.insert("reason".into(), text("none"));
            row.fields.insert(
                "assignmentStatus".into(),
                text(AssignmentStatus::ProcessGroup.as_str()),
            );
            row.fields
                .insert("closeProof".into(), text("verified_group"));
            row.fields.insert("closeProofAt".into(), text(at));
            Ok(None)
        });
        match written {
            Ok(_) => return Ok(()),
            Err(error) if error.code == ErrorCode::Conflict => last = Some(error),
            Err(error) => return Err(error),
        }
        let Some(again) = store.get(COLLECTION, &tree.id)? else {
            break;
        };
        let same = field_string(&again, "treeId") == field_string(tree, "treeId");
        if same && field_string(&again, "closeProof") == Some("verified_group") {
            return Ok(());
        }
        if !same || !awaits_group_proof(&again) {
            break;
        }
        seen = again;
    }
    Err(last.unwrap_or_else(|| WeftonError {
        code: ErrorCode::Conflict,
        message: "run record write conflicted".into(),
        details: BTreeMap::new(),
    }))
}

pub fn record_close(
    store: &dyn StorePort,
    ids: &RunIds,
    at: &str,
    phase: ClosePhase,
    mode: Option<TreeCloseMode>,
    closed: Option<&CloseResult>,
) -> Result<(), RecordFailure> {
    let (result, reason) = match closed {
        Some(done) => (
            cleanup_name(&done.cleanup),
            done.reason.as_deref().map_or("none".to_string(), code),
        ),
        None => (
            "not_closed",
            if opened_isolation_started(store, ids) {
                "not_once_run".to_string()
            } else {
                "no_owned_tree".to_string()
            },
        ),
    };
    let mut fields = common(ids, "cleanup", at, "close_runtime", result, &reason);
    fields.insert("phase".into(), text(phase.as_str()));
    fields.insert(
        "mode".into(),
        match mode {
            Some(TreeCloseMode::Drain) => text("drain"),
            Some(TreeCloseMode::Cancel) => text("cancel"),
            None => JsonValue::Null,
        },
    );
    let tree = store.get(COLLECTION, &row_id(ids, "owned-process-tree"));
    let tree_id = tree
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .and_then(|row| field_string(row, "treeId"));
    fields.insert("treeId".into(), tree_id.map_or(JsonValue::Null, text));
    fields.insert(
        "runtimeSessionId".into(),
        closed.map_or(JsonValue::Null, |done| text(&done.runtime_session_id)),
    );
    write_row(store, ids, "cleanup", fields)
        .map_err(|error| RecordFailure::row("cleanup", error))?;
    if let Some(closed) = closed {
        tree.and_then(|tree| {
            tree.as_ref().map_or(Ok(()), |tree| {
                record_process_group_proof(store, ids, closed, tree, at)
            })
        })
        .map_err(|error| RecordFailure::row("owned-process-tree", error))?;
    }
    Ok(())
}

pub fn opened_isolation_started(store: &dyn StorePort, ids: &RunIds) -> bool {
    store
        .get(COLLECTION, &row_id(ids, "isolation"))
        .ok()
        .flatten()
        .is_some_and(|row| field_string(&row, "result") == Some("started"))
}

#[cfg(test)]
mod runrec_retention_tests {
    use super::*;

    #[test]
    fn bound_row_preserves_model_and_effort() {
        let mut fields = BTreeMap::from([
            ("kind".into(), text("native-rpc")),
            ("model".into(), text(&"m".repeat(120))),
            ("effort".into(), text("medium")),
            ("message".into(), text(&"x".repeat(MAX_ROW_BYTES * 2))),
        ]);
        let model = fields["model"].clone();
        let effort = fields["effort"].clone();
        bound_row(&mut fields).unwrap();
        assert_eq!(fields["model"], model);
        assert_eq!(fields["effort"], effort);
        assert!(row_bytes(&fields) <= MAX_ROW_BYTES);
    }
}
