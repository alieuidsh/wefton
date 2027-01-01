use std::collections::BTreeMap;

use regex::{Regex, RegexBuilder};
use serde_json::Value as Json;
use wefton_contracts::turn_contract::TurnStatus;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::output_sanitize::{
    CsiPattern, OscNewline, OutputSanitizeOptions, sanitize_output_text, sanitize_output_value,
};

use crate::captured_child::{CaptureOutcome, CaptureRequest, CaptureResult, run_captured};
use crate::structured_cli::StructuredFailureReason as Reason;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseMode {
    Jsonl,
    Text,
    Json,
    Events,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonMap {
    pub reply_field: String,
    pub status_field: Option<String>,
    pub ok_values: Option<Vec<String>>,
    pub usage_field: Option<String>,
    pub session_field: Option<String>,
}

pub fn normalize_json_map(
    json_map: &wefton_foundation::core_error::JsonValue,
) -> Result<crate::structured_cli::JsonMap, wefton_foundation::core_error::WeftonError> {
    let fail = |message: &str| invalid(&format!("jsonMap: {message}"));
    let JsonValue::Object(map) = json_map else {
        return Err(fail("an object is required with parse json"));
    };
    const ALLOWED: [&str; 11] = [
        "format",
        "replyField",
        "statusField",
        "okValues",
        "usageField",
        "sessionField",
        "reply_field",
        "status_field",
        "ok_values",
        "usage_field",
        "session_field",
    ];
    if let Some(key) = map.keys().find(|key| !ALLOWED.contains(&key.as_str())) {
        return Err(fail(&format!("unknown key {key}")));
    }
    let field = |name: &str, alias: &str| -> Result<Option<String>, WeftonError> {
        match map.get(name).or_else(|| map.get(alias)) {
            None => Ok(None),
            Some(JsonValue::String(text)) if is_field_name(text) => Ok(Some(text.clone())),
            Some(_) => Err(fail(&format!(
                "{name} must be a top-level key of letters, digits and underscores"
            ))),
        }
    };
    let Some(reply_field) = field("replyField", "reply_field")? else {
        return Err(fail("replyField is required"));
    };
    let status_field = field("statusField", "status_field")?;
    let ok_values = match map.get("okValues").or_else(|| map.get("ok_values")) {
        Some(values) => {
            if status_field.is_none() {
                return Err(fail("okValues needs statusField"));
            }
            let list = match values {
                JsonValue::Array(items) if !items.is_empty() => items
                    .iter()
                    .map(|item| match item {
                        JsonValue::String(text) => Some(text.clone()),
                        _ => None,
                    })
                    .collect::<Option<Vec<String>>>(),
                _ => None,
            };
            Some(list.ok_or_else(|| fail("okValues must be a non-empty array of strings"))?)
        }
        None if status_field.is_some() => Some(vec!["SUCCESS".to_string()]),
        None => None,
    };
    Ok(JsonMap {
        reply_field,
        status_field,
        ok_values,
        usage_field: field("usageField", "usage_field")?,
        session_field: field("sessionField", "session_field")?,
    })
}

pub fn normalize_event_map(
    output: &wefton_foundation::core_error::JsonValue,
) -> Result<crate::structured_cli::EventMap, WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let fail = |message: String| invalid(&message);
    let JsonValue::Object(map) = output else {
        return Err(fail("eventMap: an object is required".into()));
    };
    const ALLOWED: [&str; 10] = [
        "format",
        "event_type_field",
        "result_event",
        "text_event",
        "error_event",
        "event_field",
        "content_field",
        "session_field_candidates",
        "result_text_field",
        "error_message_field",
    ];

    const EXTRA: [&str; 3] = [
        "ignore_parent_tool_call_id",
        "append_text_deltas",
        "content_candidates",
    ];
    if let Some(key) = map
        .keys()
        .find(|key| !ALLOWED.contains(&key.as_str()) && !EXTRA.contains(&key.as_str()))
    {
        return Err(fail(format!("eventMap: unknown key {key}")));
    }
    let field = |name: &str| -> Result<Option<String>, WeftonError> {
        match map.get(name) {
            None => Ok(None),
            Some(JsonValue::String(text)) if !text.is_empty() => Ok(Some(text.clone())),
            Some(_) => Err(fail(format!("eventMap: {name} must be a non-empty string"))),
        }
    };
    let flag = |name: &str| -> Result<bool, WeftonError> {
        match map.get(name) {
            None => Ok(false),
            Some(JsonValue::Bool(value)) => Ok(*value),
            Some(_) => Err(fail(format!("eventMap: {name} must be a boolean"))),
        }
    };
    let session_fields = match map.get("session_field_candidates") {
        None => Vec::new(),
        Some(JsonValue::Array(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(field) if !field.is_empty() => Some(field.clone()),
                _ => None,
            })
            .collect::<Option<Vec<String>>>()
            .ok_or_else(|| {
                fail("eventMap: session_field_candidates must hold non-empty strings".into())
            })?,
        Some(_) => {
            return Err(fail(
                "eventMap: session_field_candidates must be an array".into(),
            ));
        }
    };
    let content_candidates = match map.get("content_candidates") {
        None => Vec::new(),
        Some(JsonValue::Array(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(path) if !path.is_empty() => Some(path.clone()),
                _ => None,
            })
            .collect::<Option<Vec<String>>>()
            .ok_or_else(|| {
                fail("eventMap: content_candidates must hold non-empty strings".into())
            })?,
        Some(_) => {
            return Err(fail("eventMap: content_candidates must be an array".into()));
        }
    };
    Ok(crate::structured_cli::EventMap {
        event_type_field: field("event_type_field")?,
        result_event: field("result_event")?,
        text_event: field("text_event")?,
        error_event: field("error_event")?,
        fallback_type_field: field("event_field")?,
        content_field: field("content_field")?,
        content_candidates,
        session_fields,
        result_text_field: field("result_text_field")?,
        error_message_field: field("error_message_field")?,
        ignore_parent_tool_call_id: flag("ignore_parent_tool_call_id")?,
        append_text_deltas: flag("append_text_deltas")?,
    })
}

const REPLY_PATTERN_MAX_LENGTH: usize = 200;
const NESTED_QUANTIFIER: &str = r"\([^()]*(?:[+*]|\{\d)[^()]*\)(?:[+*]|\{\d)";

fn invalid(message: &str) -> WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    wefton_error(ErrorCode::InvalidInput, message, &BTreeMap::new(), &held)
}

fn is_field_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn reply_pattern_max_length() -> usize {
    REPLY_PATTERN_MAX_LENGTH
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyPatternProblem {
    TooLong,
    InvalidRegex,
    CaptureGroupCount,
    NestedQuantifier,
}

pub fn reply_pattern_problem(pattern: &str) -> Option<crate::structured_cli::ReplyPatternProblem> {
    if pattern.chars().count() > REPLY_PATTERN_MAX_LENGTH {
        return Some(ReplyPatternProblem::TooLong);
    }
    let Some(compiled) = compile_pattern(pattern) else {
        return Some(ReplyPatternProblem::InvalidRegex);
    };
    if compiled.captures_len() != 2 {
        return Some(ReplyPatternProblem::CaptureGroupCount);
    }
    let nested = Regex::new(NESTED_QUANTIFIER).is_ok_and(|guard| guard.is_match(pattern));
    nested.then_some(ReplyPatternProblem::NestedQuantifier)
}

fn compile_pattern(pattern: &str) -> Option<Regex> {
    RegexBuilder::new(pattern)
        .multi_line(true)
        .dot_matches_new_line(true)
        .build()
        .ok()
}

fn problem_text(problem: &ReplyPatternProblem) -> &'static str {
    match problem {
        ReplyPatternProblem::TooLong => "must be at most 200 characters",
        ReplyPatternProblem::InvalidRegex => "must be a valid regular expression",
        ReplyPatternProblem::CaptureGroupCount => "must contain exactly one capture group",
        ReplyPatternProblem::NestedQuantifier => {
            "must not contain a nested quantifier such as (a+)+"
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventMap {
    pub event_type_field: Option<String>,
    pub result_event: Option<String>,
    pub text_event: Option<String>,
    pub error_event: Option<String>,
    pub fallback_type_field: Option<String>,
    pub content_field: Option<String>,

    pub content_candidates: Vec<String>,
    pub session_fields: Vec<String>,
    pub result_text_field: Option<String>,
    pub error_message_field: Option<String>,
    pub ignore_parent_tool_call_id: bool,

    pub append_text_deltas: bool,
}

pub fn utf8_env_defaults() -> wefton_contracts::child_env::ChildEnvironment {
    [("PYTHONUTF8", "1"), ("PYTHONIOENCODING", "utf-8")]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

#[derive(Clone, PartialEq, Eq)]
pub struct StructuredCliRequest {
    pub command: String,
    pub argv: Vec<String>,
    pub cwd: std::path::PathBuf,
    pub env: wefton_contracts::child_env::ChildEnvironment,
    pub exact_env: bool,
    pub input: Option<Vec<u8>>,
    pub timeout_ms: u64,
    pub max_output_bytes: Option<u64>,
    pub parse: crate::structured_cli::ParseMode,
    pub event_map: Option<crate::structured_cli::EventMap>,
    pub json_map: Option<crate::structured_cli::JsonMap>,
    pub reply_pattern: Option<String>,
    pub result_grace_ms: u64,
}

impl std::fmt::Debug for StructuredCliRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StructuredCliRequest")
            .field("command", &self.command)
            .field("argv", &format_args!("<redacted>"))
            .field("cwd", &self.cwd)
            .field("env", &format_args!("<redacted>"))
            .field("exact_env", &self.exact_env)
            .field("input", &format_args!("<redacted>"))
            .field("timeout_ms", &self.timeout_ms)
            .field("max_output_bytes", &self.max_output_bytes)
            .field("parse", &self.parse)
            .field("event_map", &self.event_map)
            .field("json_map", &self.json_map)
            .field("reply_pattern", &self.reply_pattern)
            .field("result_grace_ms", &self.result_grace_ms)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum StructuredFailureReason {
    SpawnError,
    Timeout,
    ResumeMissing,
    Cancelled,
    AuthFailed,
    OutputLimit,
    ExitCode,
    Signalled(String),
    ReportedError,
    IncompleteReply,

    RateLimited,
    EmptyReply,
    ProtocolError,
    Classified(String),
}

impl std::fmt::Debug for StructuredFailureReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SpawnError => f.write_str("SpawnError"),
            Self::Timeout => f.write_str("Timeout"),
            Self::ResumeMissing => f.write_str("ResumeMissing"),
            Self::Cancelled => f.write_str("Cancelled"),
            Self::AuthFailed => f.write_str("AuthFailed"),
            Self::OutputLimit => f.write_str("OutputLimit"),
            Self::ExitCode => f.write_str("ExitCode"),
            Self::Signalled(signal) => f.debug_tuple("Signalled").field(signal).finish(),
            Self::ReportedError => f.write_str("ReportedError"),
            Self::IncompleteReply => f.write_str("IncompleteReply"),
            Self::RateLimited => f.write_str("RateLimited"),
            Self::EmptyReply => f.write_str("EmptyReply"),
            Self::ProtocolError => f.write_str("ProtocolError"),
            Self::Classified(_) => f
                .debug_tuple("Classified")
                .field(&format_args!("<redacted>"))
                .finish(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct StructuredCliResult {
    pub status: wefton_contracts::turn_contract::TurnStatus,
    pub exit_code: Option<i32>,
    pub os_error_code: Option<String>,
    pub reply: Option<String>,
    pub partial_output: String,
    pub stderr_tail: String,
    pub events: Vec<wefton_foundation::core_error::JsonValue>,
    pub duration_ms: u64,
    pub reason: Option<crate::structured_cli::StructuredFailureReason>,
    /// The vendor's typed failure value from the exact table per vendor,
    /// set only by the remaps from typed fields (never from words).
    pub typed_class: Option<wefton_contracts::turn_contract::FailureClass>,
    /// When the vendor's error channel named a future quota reset time.
    pub quota_reset_at: Option<std::time::SystemTime>,
    pub usage: Option<wefton_foundation::core_error::JsonValue>,
    pub usage_model: Option<String>,
    pub usage_model_ambiguous: bool,
    pub session_id: Option<String>,
    pub result_grace_expired: bool,
    pub cleanup: wefton_contracts::turn_contract::CleanupStatus,
}

impl std::fmt::Debug for StructuredCliResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StructuredCliResult")
            .field("status", &self.status)
            .field("exit_code", &self.exit_code)
            .field("os_error_code", &self.os_error_code)
            .field("reply", &format_args!("<redacted>"))
            .field("partial_output", &format_args!("<redacted>"))
            .field("stderr_tail", &format_args!("<redacted>"))
            .field("events", &format_args!("<redacted>"))
            .field("duration_ms", &self.duration_ms)
            .field("reason", &self.reason)
            .field("typed_class", &self.typed_class)
            .field("quota_reset_at", &self.quota_reset_at)
            .field("usage", &format_args!("<redacted>"))
            .field("usage_model", &self.usage_model)
            .field("usage_model_ambiguous", &self.usage_model_ambiguous)
            .field("session_id", &format_args!("<redacted>"))
            .field("result_grace_expired", &self.result_grace_expired)
            .field("cleanup", &self.cleanup)
            .finish()
    }
}

pub(crate) type Record = BTreeMap<String, JsonValue>;

fn sanitize_options() -> OutputSanitizeOptions {
    OutputSanitizeOptions {
        csi_pattern: CsiPattern::Output,
        osc_newline: OscNewline::Span,
    }
}

fn to_json(value: Json) -> JsonValue {
    match value {
        Json::Null => JsonValue::Null,
        Json::Bool(flag) => JsonValue::Bool(flag),
        Json::Number(n) => JsonValue::Number(match (n.as_u64(), n.as_i64()) {
            (Some(unsigned), _) => JsonNumber::from_u64(unsigned),
            (None, Some(signed)) => JsonNumber::from_i64(signed),
            _ => JsonNumber::Float(n.as_f64().unwrap_or(0.0)),
        }),
        Json::String(text) => JsonValue::String(text),
        Json::Array(items) => JsonValue::Array(items.into_iter().map(to_json).collect()),
        Json::Object(map) => {
            JsonValue::Object(map.into_iter().map(|(k, v)| (k, to_json(v))).collect())
        }
    }
}

pub(crate) fn parse_record(text: &str) -> Option<Record> {
    let value = serde_json::from_str::<Json>(text).ok()?;
    match sanitize_output_value(to_json(value), &sanitize_options()) {
        JsonValue::Object(record) => Some(record),
        _ => None,
    }
}

fn parse_error_event(line: &str, max_chars: usize) -> JsonValue {
    let kept: String = line.chars().take(max_chars).collect();
    JsonValue::Object(Record::from([
        (
            "type".to_string(),
            JsonValue::String("parse_error".to_string()),
        ),
        ("line".to_string(), JsonValue::String(kept)),
    ]))
}

pub(crate) fn text_at<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    match record.get(key) {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn lookup_path<'a>(record: &'a Record, path: &str) -> Option<&'a str> {
    if !path.contains('.') {
        return text_at(record, path);
    }
    let mut current = record;
    let mut segments = path.split('.');
    let last = segments.next_back()?;
    for segment in segments {
        match current.get(segment) {
            Some(JsonValue::Object(next)) => current = next,
            _ => return None,
        }
    }
    text_at(current, last)
}

fn is_true(record: &Record, key: &str) -> bool {
    matches!(record.get(key), Some(JsonValue::Bool(true)))
}

fn event_type<'a>(record: &'a Record, field: &str, fallback: Option<&str>) -> Option<&'a str> {
    text_at(record, field).or_else(|| fallback.and_then(|name| text_at(record, name)))
}

#[derive(Default)]
struct Summary {
    events: Vec<JsonValue>,
    reply: Option<String>,
    complete: bool,
    reported_error: bool,
    saw_assistant_reply: bool,
    session_id: Option<String>,
    usage: Option<JsonValue>,
}

pub(crate) fn lines_of(stdout: &str) -> impl DoubleEndedIterator<Item = &str> {
    stdout
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
}

fn text_reply(stdout: &str, pattern: Option<&str>) -> String {
    let last = pattern.and_then(compile_pattern).and_then(|compiled| {
        let found = compiled.captures_iter(stdout).last()?;
        Some(found.get(1)?.as_str().trim().to_string())
    });
    last.filter(|group| !group.is_empty())
        .unwrap_or_else(|| stdout.trim().to_string())
}

fn summarize_jsonl(stdout: &str) -> Summary {
    let mut summary = Summary::default();
    for line in lines_of(stdout) {
        let Some(record) = parse_record(line) else {
            summary.events.push(parse_error_event(line, usize::MAX));
            continue;
        };
        if text_at(&record, "type") == Some("result") {
            summary.reply = text_at(&record, "text").map(str::to_string);
            summary.reported_error = is_true(&record, "is_error");
        }
        summary.events.push(JsonValue::Object(record));
    }
    summary
}

fn summarize_events(stdout: &str, config: &EventMap) -> Summary {
    let name = |value: &Option<String>, default: &'static str| {
        value.clone().unwrap_or_else(|| default.to_string())
    };
    let type_field = name(&config.event_type_field, "type");
    let result_event = name(&config.result_event, "result");
    let text_event = name(&config.text_event, "text");
    let error_event = name(&config.error_event, "error");
    let mut summary = Summary::default();
    let mut reply = String::new();
    for line in lines_of(stdout) {
        let Some(record) = parse_record(line) else {
            summary.events.push(parse_error_event(line, 200));
            continue;
        };
        summary.events.push(JsonValue::Object(record.clone()));
        let kind = event_type(&record, &type_field, config.fallback_type_field.as_deref());
        let is_result = kind == Some(result_event.as_str());
        let is_error = kind == Some(error_event.as_str());
        if is_result || is_error {
            let usage = record
                .get("usage")
                .filter(|usage| matches!(usage, JsonValue::Object(_)));
            if !is_true(&record, "usage_is_incomplete") && usage.is_some() {
                summary.usage = usage.cloned();
            }
        }
        let child_call = record.get("parentToolCallId").is_some_and(|id| {
            let empty = [
                JsonValue::Null,
                JsonValue::Bool(false),
                JsonValue::String(String::new()),
            ];
            !empty.contains(id)
        });
        let ignored_child = config.ignore_parent_tool_call_id && child_call;
        if !ignored_child && !config.session_fields.is_empty() {
            let named = config
                .session_fields
                .iter()
                .filter_map(|field| text_at(&record, field));
            let nested = match record.get("data") {
                Some(JsonValue::Object(data)) => text_at(data, "sessionId"),
                _ => None,
            };
            if let Some(session) = named.chain(nested).find(|session| !session.is_empty()) {
                summary.session_id = Some(session.to_string());
            }
        }
        if kind == Some(text_event.as_str()) && !ignored_child {
            let paths: Vec<&str> = config
                .content_field
                .iter()
                .map(String::as_str)
                .chain(config.content_candidates.iter().map(String::as_str))
                .collect();
            let mut found = None;
            if paths.is_empty() {
                found = text_at(&record, "text");
            } else {
                for path in &paths {
                    if let Some(text) = lookup_path(&record, path) {
                        found = Some(text);
                        break;
                    }
                }
            }
            if let Some(text) = found {
                summary.saw_assistant_reply |= config.ignore_parent_tool_call_id;
                if !paths.is_empty() && !config.append_text_deltas {
                    reply.clear();
                }
                reply.push_str(text);
            }
        }
        if is_error {
            summary.reported_error = true;
        }
        if is_result {
            let stopped = text_at(&record, "stopReason") == Some("error");
            let failed = is_true(&record, "is_error") || stopped;
            summary.reported_error |= failed;
            summary.complete = !failed;
            let field = config.result_text_field.as_deref().unwrap_or("text");
            if let (false, Some(text)) = (summary.saw_assistant_reply, text_at(&record, field))
                && !text.is_empty()
            {
                reply = text.to_string();
            }
            if let Some(session) =
                text_at(&record, "sessionId").filter(|s| !ignored_child && !s.is_empty())
            {
                summary.session_id = Some(session.to_string());
            }
        }
    }
    summary.reply = Some(reply);
    summary
}

fn summarize_pi(stdout: &str) -> Summary {
    let (mut last, mut settled, mut aborted) = (None, false, false);
    for record in lines_of(stdout).filter_map(parse_record) {
        match (text_at(&record, "type"), record.get("message")) {
            (Some("message_end"), Some(JsonValue::Object(message)))
                if text_at(message, "role") == Some("assistant") =>
            {
                last = Some(message.clone());
            }
            (Some("agent_settled"), _) => (settled, aborted) = (true, is_true(&record, "aborted")),
            _ => {}
        }
    }
    let mut summary = Summary::default();
    let Some(message) = last else { return summary };
    summary.reported_error = text_at(&message, "stopReason") == Some("error");
    summary.complete = settled && !aborted;
    if let Some(JsonValue::Array(blocks)) = message.get("content") {
        let texts: Vec<&str> = blocks
            .iter()
            .filter_map(|block| match block {
                JsonValue::Object(block) if text_at(block, "type") == Some("text") => {
                    text_at(block, "text")
                }
                _ => None,
            })
            .collect();
        summary.reply = Some(texts.join("\n").trim().to_string());
    }
    summary
}

fn parse_json_object(stdout: &str) -> (Option<Record>, String) {
    json_answer(stdout, parse_record)
}

/// Use the same envelope for reply extraction and vendor diagnostics.
/// A whole object may span lines. With a banner, the last object line wins.
pub(crate) fn json_answer<T>(
    stdout: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> (Option<T>, String) {
    if let Some(record) = parse(stdout.trim()) {
        return (Some(record), String::new());
    }
    let mut lines = lines_of(stdout).rev().peekable();
    let last = lines.peek().copied().unwrap_or_default().to_owned();
    (lines.find_map(parse), last)
}

fn failed(
    base: &StructuredCliResult,
    reason: Reason,
    events: Vec<JsonValue>,
) -> StructuredCliResult {
    StructuredCliResult {
        reason: Some(reason),
        typed_class: None,
        quota_reset_at: None,
        events,
        ..base.clone()
    }
}

fn classify_json(
    stdout: &str,
    map: Option<&JsonMap>,
    base: StructuredCliResult,
) -> StructuredCliResult {
    let incomplete = Reason::IncompleteReply;
    let (object, last_line) = parse_json_object(stdout);
    let (Some(object), Some(map)) = (object, map) else {
        return failed(&base, incomplete, vec![parse_error_event(&last_line, 200)]);
    };
    let mut base = base;
    base.reply = text_at(&object, &map.reply_field)
        .filter(|reply| !reply.trim().is_empty())
        .map(str::to_owned);
    if let Some(status_field) = &map.status_field {
        let default = ["SUCCESS".to_string()];
        let ok_values = map.ok_values.as_deref().unwrap_or(&default);
        match text_at(&object, status_field) {
            Some(status) if ok_values.iter().any(|ok| ok == status) => {}
            _ => return failed(&base, Reason::ReportedError, Vec::new()),
        }
    }
    if base.reply.is_none() {
        return failed(&base, incomplete, Vec::new());
    }
    let usage = map.usage_field.as_ref().and_then(|name| object.get(name));
    let session = map
        .session_field
        .as_deref()
        .and_then(|name| text_at(&object, name));
    StructuredCliResult {
        status: TurnStatus::Completed,
        usage: usage
            .filter(|usage| matches!(usage, JsonValue::Object(_)))
            .cloned(),
        session_id: session
            .filter(|session| !session.is_empty())
            .map(str::to_string),
        ..base
    }
}

pub fn classify_structured(
    capture: &crate::captured_child::CaptureResult,
    parse: crate::structured_cli::ParseMode,
    json_map: Option<&crate::structured_cli::JsonMap>,
    reply_pattern: Option<&str>,
    event_map: Option<&crate::structured_cli::EventMap>,
) -> crate::structured_cli::StructuredCliResult {
    let stdout = sanitize_output_text(&capture.stdout, &sanitize_options());
    let mut summary = match (&parse, event_map) {
        (ParseMode::Json, _) => Summary::default(),
        (ParseMode::Text, _) => Summary {
            reply: Some(text_reply(&stdout, reply_pattern)),
            ..Summary::default()
        },
        (ParseMode::Jsonl, _) => summarize_jsonl(&stdout),
        (ParseMode::Events, Some(config)) => summarize_events(&stdout, config),
        (ParseMode::Events, None) => summarize_pi(&stdout),
    };
    let mut base = StructuredCliResult {
        status: TurnStatus::Failed,
        exit_code: capture.exit_code,
        os_error_code: capture.os_error_code.clone(),
        reply: if parse == ParseMode::Json {
            json_map.and_then(|map| {
                let (record, _) = parse_json_object(&stdout);
                text_at(&record?, &map.reply_field)
                    .filter(|reply| !reply.trim().is_empty())
                    .map(str::to_owned)
            })
        } else if parse == ParseMode::Text
            && capture.outcome == CaptureOutcome::Exited
            && capture.exit_code != Some(0)
        {
            // Unstructured failed stdout can be a diagnosis or a banner.
            None
        } else {
            summary
                .reply
                .take()
                .filter(|reply| !reply.trim().is_empty())
        },
        partial_output: stdout.clone(),
        stderr_tail: sanitize_output_text(&capture.stderr_tail, &sanitize_options()),
        events: Vec::new(),
        duration_ms: capture.duration_ms,
        reason: None,
        typed_class: None,
        quota_reset_at: None,
        usage: None,
        usage_model: None,
        usage_model_ambiguous: false,
        session_id: None,
        result_grace_expired: capture.result_grace_expired,
        cleanup: capture.cleanup_status(),
    };
    let early = match &capture.outcome {
        CaptureOutcome::Exited => None,
        CaptureOutcome::Signalled(signal) => {
            Some((TurnStatus::Failed, Reason::Signalled(signal.clone())))
        }
        CaptureOutcome::SpawnError => Some((TurnStatus::Failed, Reason::SpawnError)),
        CaptureOutcome::TimedOut => Some((TurnStatus::TimedOut, Reason::Timeout)),
        CaptureOutcome::Cancelled => Some((TurnStatus::Cancelled, Reason::Cancelled)),
        CaptureOutcome::OutputLimit => Some((TurnStatus::Failed, Reason::OutputLimit)),
        CaptureOutcome::ResumeMissing => Some((TurnStatus::Failed, Reason::ResumeMissing)),
    };
    if let Some((status, reason)) = early {
        return StructuredCliResult {
            status,
            reason: Some(reason),
            typed_class: None,
            quota_reset_at: None,
            events: summary.events,
            ..base
        };
    }
    base.usage = summary.usage.take();
    let exit_failed = match capture.exit_code {
        Some(code) => code != 0,
        None => !capture.result_grace_expired,
    };
    if exit_failed {
        return failed(&base, Reason::ExitCode, summary.events);
    }
    if parse == ParseMode::Json {
        return classify_json(&stdout, json_map, base);
    }
    if summary.reported_error {
        return failed(&base, Reason::ReportedError, summary.events);
    }
    match base.reply.as_ref() {
        Some(_) if parse != ParseMode::Events || summary.complete => StructuredCliResult {
            status: TurnStatus::Completed,
            events: summary.events,
            session_id: summary.session_id,
            ..base
        },
        _ => {
            let child_only = event_map.is_some_and(|config| config.ignore_parent_tool_call_id);
            let reason = if summary.saw_assistant_reply && child_only {
                Reason::EmptyReply
            } else {
                Reason::IncompleteReply
            };
            failed(&base, reason, summary.events)
        }
    }
}

pub fn run_structured_cli(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    parent_env: &wefton_contracts::child_env::ChildEnvironment,
    request: &crate::structured_cli::StructuredCliRequest,
    cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    observer: &mut dyn crate::captured_child::CaptureObserver,
) -> Result<crate::structured_cli::StructuredCliResult, wefton_foundation::core_error::WeftonError>
{
    match (&request.parse, &request.json_map) {
        (ParseMode::Json, Some(map)) => {
            let names = [Some(&map.reply_field), map.status_field.as_ref()]
                .into_iter()
                .chain([map.usage_field.as_ref(), map.session_field.as_ref()]);
            if !names.flatten().all(|name| is_field_name(name)) {
                let rule = "fields must be top-level keys of letters, digits and underscores";
                return Err(invalid(&format!("jsonMap: {rule}")));
            }
            if map
                .ok_values
                .as_ref()
                .is_some_and(|v| v.is_empty() || map.status_field.is_none())
            {
                return Err(invalid(
                    "jsonMap: okValues needs statusField and at least one value",
                ));
            }
        }
        (ParseMode::Json, None) => {
            return Err(invalid("jsonMap: an object is required with parse json"));
        }
        (_, Some(_)) => return Err(invalid("jsonMap is only valid with parse json")),
        (_, None) => {}
    }
    if let Some(pattern) = &request.reply_pattern {
        if request.parse != ParseMode::Text {
            return Err(invalid("replyPattern is only valid with parse text"));
        }
        if let Some(problem) = reply_pattern_problem(pattern) {
            return Err(invalid(&format!("replyPattern {}", problem_text(&problem))));
        }
    }
    if request.command.is_empty() {
        return Err(invalid("command must be a non-empty string"));
    }
    let classify = |capture: &CaptureResult| {
        let (map, pattern) = (request.json_map.as_ref(), request.reply_pattern.as_deref());
        let events = request.event_map.as_ref();
        classify_structured(capture, request.parse.clone(), map, pattern, events)
    };
    let mut env = request.env.clone();
    if !request.exact_env {
        for (name, value) in utf8_env_defaults() {
            if !parent_env.contains_key(&name) && !env.contains_key(&name) {
                env.insert(name, value);
            }
        }
    }
    let some = |text: &str| Some(text.to_string());
    let (result_event, type_field, fallback) = match (&request.parse, &request.event_map) {
        (ParseMode::Jsonl, _) => (some("result"), some("type"), None),
        (ParseMode::Events, None) => (some("agent_settled"), some("type"), None),
        (ParseMode::Events, Some(config)) => (
            config.result_event.clone().or_else(|| some("result")),
            config.event_type_field.clone().or_else(|| some("type")),
            config.fallback_type_field.clone(),
        ),
        _ => (None, None, None),
    };
    let capture_request = CaptureRequest {
        command: request.command.clone(),
        argv: request.argv.clone(),
        cwd: request.cwd.clone(),
        env,
        exact_env: request.exact_env,
        input: request.input.clone(),
        timeout_ms: request.timeout_ms,
        spawn_timeout_ms: None,
        max_output_bytes: request.max_output_bytes,
        result_grace_ms: request.result_grace_ms,
        stop_on_result: matches!(request.parse, ParseMode::Jsonl | ParseMode::Events),
        result_is_json: false,
        result_event,
        event_type_field: type_field,
        fallback_type_field: fallback,
    };
    let capture = run_captured(process, parent_env, &capture_request, cancel, observer)?;
    Ok(classify(&capture))
}

#[cfg(test)]
mod tests {
    #[test]
    fn debug_redacts_message_body() {
        let record = crate::structured_cli::StructuredCliResult {
            status: wefton_contracts::turn_contract::TurnStatus::Completed,
            exit_code: None,
            os_error_code: None,
            reply: Some("SYNTH_BODY_SECRET".to_string()),
            partial_output: String::new(),
            stderr_tail: String::new(),
            events: Vec::new(),
            duration_ms: 0,
            reason: None,
            typed_class: None,
            quota_reset_at: None,
            usage: None,
            usage_model: None,
            usage_model_ambiguous: false,
            session_id: None,
            result_grace_expired: false,
            cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
        };
        let debug = format!("{record:?}");
        assert!(!debug.contains("SYNTH_BODY_SECRET"));
        assert!(debug.contains("<redacted>"));
    }

    #[test]
    fn debug_redacts_output_events_usage_and_reason() {
        use wefton_foundation::core_error::JsonValue;

        let record = crate::structured_cli::StructuredCliResult {
            status: wefton_contracts::turn_contract::TurnStatus::Failed,
            exit_code: None,
            os_error_code: None,
            reply: Some("SYNTH_REPLY_SECRET".to_string()),
            partial_output: "SYNTH_PARTIAL_SECRET".to_string(),
            stderr_tail: "SYNTH_STDERR_SECRET".to_string(),
            events: vec![JsonValue::String("SYNTH_EVENT_SECRET".to_string())],
            duration_ms: 0,
            reason: Some(crate::structured_cli::StructuredFailureReason::Classified(
                "SYNTH_REASON_SECRET".to_string(),
            )),
            typed_class: None,
            quota_reset_at: None,
            usage: Some(JsonValue::String("SYNTH_USAGE_SECRET".to_string())),
            usage_model: None,
            usage_model_ambiguous: false,
            session_id: None,
            result_grace_expired: false,
            cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
        };
        let debug = format!("{record:?}");
        for secret in [
            "SYNTH_REPLY_SECRET",
            "SYNTH_PARTIAL_SECRET",
            "SYNTH_STDERR_SECRET",
            "SYNTH_EVENT_SECRET",
            "SYNTH_REASON_SECRET",
            "SYNTH_USAGE_SECRET",
        ] {
            assert!(!debug.contains(secret));
        }
        assert!(debug.contains("<redacted>"));
        assert!(debug.contains("Classified"));
    }

    #[test]
    fn debug_redacts_runtime_session_ids() {
        let record = crate::structured_cli::StructuredCliResult {
            status: wefton_contracts::turn_contract::TurnStatus::Completed,
            exit_code: None,
            os_error_code: None,
            reply: None,
            partial_output: String::new(),
            stderr_tail: String::new(),
            events: Vec::new(),
            duration_ms: 0,
            reason: None,
            typed_class: None,
            quota_reset_at: None,
            usage: None,
            usage_model: None,
            usage_model_ambiguous: false,
            session_id: Some("SYNTH_SESSION_SECRET".to_string()),
            result_grace_expired: false,
            cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
        };
        let debug = format!("{record:?}");
        assert!(!debug.contains("SYNTH_SESSION_SECRET"));
        assert!(debug.contains("<redacted>"));
    }
}
