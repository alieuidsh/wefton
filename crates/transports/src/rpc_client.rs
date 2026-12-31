use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value as Json;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
    TreeLivenessRequest, TreeLivenessStatus,
};
use wefton_contracts::turn_contract::{FailureClass, TurnDeadline};
use wefton_execution_ports::process::{ChildHandle, ProcessPort};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::output_sanitize::{
    CsiPattern, OscNewline, OutputSanitizeOptions, sanitize_output_text,
};

pub fn default_request_timeout_ms() -> u64 {
    30_000
}

pub fn default_drain_timeout_ms() -> u64 {
    5_000
}

pub fn kill_grace_ms() -> u64 {
    2_000
}

pub fn exit_flush_grace_ms() -> u64 {
    1_000
}

pub fn tree_kill_bound_ms() -> u64 {
    30_000
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcClientOptions {
    pub request_timeout_ms: u64,
    pub drain_timeout_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestBound {
    Default,
    Finite(u64),
    Outer(wefton_contracts::turn_contract::TurnDeadline),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcFailureReason {
    Timeout,
    ProcessExited,
    LineTooLarge,
    SpawnFailed,
    WriteFailed,
    JsonRpcError,
    UnmatchedResponse,
    ChildError,
    StdinClosed,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcExit {
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
}

pub type NotificationHandler =
    Box<dyn FnMut(&wefton_foundation::core_error::JsonValue, &str) + Send>;

pub type RequestHandler = Box<
    dyn FnMut(
            &wefton_foundation::core_error::JsonValue,
            &str,
        ) -> Result<
            wefton_foundation::core_error::JsonValue,
            wefton_foundation::core_error::WeftonError,
        > + Send,
>;

pub type Unsubscribe = Box<dyn FnOnce() + Send>;

pub type ErrorObserver = Box<dyn FnMut(wefton_foundation::core_error::WeftonError) + Send>;

pub type StderrObserver = Box<dyn FnMut(String) + Send>;

pub trait RpcChannel: Send + Sync {
    fn request(
        &self,
        _method: &str,
        _params: &wefton_foundation::core_error::JsonValue,
        _bound: &crate::rpc_client::RequestBound,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn request_model_option(
        &self,
        method: &str,
        params: &JsonValue,
        bound: &RequestBound,
    ) -> Answer {
        self.request(method, params, bound)
    }
    fn use_acp_profile(&self) {}
    fn ignored_responses(&self) -> (u64, Option<JsonValue>) {
        (0, None)
    }
    fn request_with_receipt(
        &self,
        method: &str,
        params: &JsonValue,
        bound: &RequestBound,
        written: &mut dyn FnMut(),
    ) -> Answer {
        written();
        self.request(method, params, bound)
    }
    fn request_cancellable(
        &self,
        method: &str,
        params: &JsonValue,
        bound: &RequestBound,
        cancel: &dyn Fn() -> bool,
    ) -> Answer {
        if cancel() {
            return Err(request_cancelled(method));
        }
        self.request(method, params, bound)
    }
    fn notify(
        &self,
        _method: &str,
        _params: &wefton_foundation::core_error::JsonValue,
        _bound: &crate::rpc_client::RequestBound,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn on_notification(
        &self,
        _method: &str,
        _handler: crate::rpc_client::NotificationHandler,
    ) -> crate::rpc_client::Unsubscribe;
    fn on_request(
        &self,
        _method: &str,
        _handler: crate::rpc_client::RequestHandler,
    ) -> crate::rpc_client::Unsubscribe;
    fn exit_status(&self) -> Option<crate::rpc_client::RpcExit>;
    fn oom_killed(&self) -> bool {
        false
    }
    fn process_limit(&self) -> Option<wefton_execution_ports::process::ProcessLimitEvidence> {
        None
    }

    fn limit_stop_reason(&self) -> Option<wefton_execution_ports::process::LimitStop> {
        use wefton_execution_ports::process::{LimitResource, LimitStop};
        self.oom_killed()
            .then(|| LimitStop::new(LimitResource::Memory, None, None))
    }
    fn end_reason_unreadable(&self) -> bool {
        false
    }
    fn process_members(&self) -> Option<Vec<(u32, String)>> {
        None
    }
    fn wait_exit(
        &self,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
    ) -> Result<crate::rpc_client::RpcExit, wefton_foundation::core_error::WeftonError>;
    fn close(
        &self,
        _mode: wefton_contracts::platform_tree_records::TreeCloseMode,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub fn spawn_rpc_client(
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    options: &crate::rpc_client::RpcClientOptions,
    on_error: crate::rpc_client::ErrorObserver,
    on_stderr: crate::rpc_client::StderrObserver,
) -> Result<Box<dyn crate::rpc_client::RpcChannel>, wefton_foundation::core_error::WeftonError> {
    spawn_stdio_client(process, request, options, on_error, on_stderr, false)
}

pub(crate) fn spawn_stdio_client(
    process: Arc<dyn ProcessPort>,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    options: &RpcClientOptions,
    on_error: ErrorObserver,
    on_stderr: StderrObserver,
    acp: bool,
) -> Result<Box<dyn RpcChannel>, WeftonError> {
    if request.command.is_empty() {
        return Err(invalid("command must be a non-empty string"));
    }
    let child = process
        .spawn_owned(request)
        .into_result()
        .map_err(|error| {
            if wefton_execution_ports::process::is_spawn_uncertain(&error) {
                error
            } else {
                spawn_failed(error.details.get("code"))
            }
        })?;
    let ChildHandle {
        tree,
        stdin,
        stdout,
        stderr,
    } = child;
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            ignored: acp.then_some((0, None)),
            ..State::default()
        }),
        wake: Condvar::new(),
        process,
        tree,
        options: options.clone(),
        wait_for_stderr_on_exit: !acp,
        on_error: Mutex::new(on_error),
        stdin: Mutex::new(StdinState {
            pipe: Some(stdin),
            in_flight: false,
            failed: false,
        }),
        stdin_wake: Condvar::new(),
        readers: Mutex::new(Vec::new()),
    });
    let client = StdioRpcClient {
        shared: Arc::clone(&shared),
    };
    if let Err(error) = start_threads(&shared, (stdout, stderr), on_stderr) {
        let _ = shared.kill_tree(TreeCloseMode::Cancel, "start_failed", tree_kill_bound_ms());
        return Err(error);
    }
    Ok(Box::new(client))
}

const MAX_LINE_BYTES: usize = 16_777_216;
const PREVIEW_CHARS: usize = 120;
const STDERR_TAIL_BYTES: usize = 2048;
const READ_CHUNK: usize = 65_536;
const EXIT_POLL: Duration = Duration::from_millis(25);
const WRITE_EXIT_GRACE: Duration = Duration::from_millis(200);
const SANITIZE: OutputSanitizeOptions = OutputSanitizeOptions {
    csi_pattern: CsiPattern::Output,
    osc_newline: OscNewline::Span,
};

type Answer = Result<JsonValue, WeftonError>;
type SharedNotify = Arc<Mutex<NotificationHandler>>;
type SharedRequest = Arc<Mutex<RequestHandler>>;
type CloseOutcome = Result<TreeCloseResult, WeftonError>;

impl RpcFailureReason {
    fn text(&self) -> &'static str {
        match self {
            RpcFailureReason::Timeout => "timeout",
            RpcFailureReason::ProcessExited => "process_exited",
            RpcFailureReason::LineTooLarge => "line_too_large",
            RpcFailureReason::SpawnFailed => "spawn_failed",
            RpcFailureReason::WriteFailed => "write_failed",
            RpcFailureReason::JsonRpcError => "json_rpc_error",
            RpcFailureReason::UnmatchedResponse => "unmatched_response",
            RpcFailureReason::ChildError => "child_error",
            RpcFailureReason::StdinClosed => "stdin_closed",
            RpcFailureReason::Closed => "closed",
        }
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn invalid(message: &str) -> WeftonError {
    let (message, details) = (message.to_string(), BTreeMap::new());
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details,
    }
}

fn fail(
    code: ErrorCode,
    message: &str,
    reason: &str,
    extra: Vec<(&str, JsonValue)>,
) -> WeftonError {
    let mut details: BTreeMap<String, JsonValue> = extra
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    details.insert("reason".to_string(), text(reason));
    let message = message.to_string();
    WeftonError {
        code,
        message,
        details,
    }
}

fn io_fail(message: &str, reason: RpcFailureReason, extra: Vec<(&str, JsonValue)>) -> WeftonError {
    fail(ErrorCode::IoError, message, reason.text(), extra)
}

fn truncate_utf8_tail(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let start = text.len() - max_bytes;
    let boundary = (start..text.len())
        .find(|idx| text.is_char_boundary(*idx))
        .unwrap_or(text.len());
    &text[boundary..]
}

fn push_stderr_tail(buffer: &mut String, chunk: &str) {
    buffer.push_str(chunk);
    if buffer.len() > STDERR_TAIL_BYTES {
        let cut = buffer.len() - STDERR_TAIL_BYTES;
        let boundary = (cut..buffer.len())
            .find(|idx| buffer.is_char_boundary(*idx))
            .unwrap_or(buffer.len());
        buffer.drain(..boundary);
    }
}

pub(crate) fn format_stderr_tail(raw: &str) -> String {
    let scrubbed = wefton_foundation::redact::scrub_secrets(
        raw,
        &wefton_foundation::redact::held_value_registry(),
    );
    let collapsed = scrubbed
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    let oneline = wefton_contracts::outside_text::escape_control_chars_oneline(collapsed.trim());
    truncate_utf8_tail(oneline.trim(), STDERR_TAIL_BYTES).to_owned()
}

fn end_error(method: &str, exit: Option<&RpcExit>, stderr_tail: &str) -> WeftonError {
    let Some(exit) = exit else {
        let extra = vec![("method", text(method))];
        return io_fail("client is closing", RpcFailureReason::Closed, extra);
    };
    let code = exit
        .exit_code
        .map(|c| JsonValue::Number(JsonNumber::from_i64(c.into())));
    let mut extra = vec![
        ("method", text(method)),
        ("exitCode", code.unwrap_or(JsonValue::Null)),
        (
            "signal",
            exit.signal.as_deref().map_or(JsonValue::Null, text),
        ),
    ];
    let mut message = format!("agent process exited before answering {method}");
    if let Some(code) = exit.exit_code {
        message.push_str(&format!(" (exit {code})"));
    } else if let Some(signal) = exit.signal.as_deref() {
        message.push_str(&format!(" (signal {signal})"));
    }
    let tail = format_stderr_tail(stderr_tail);
    if !tail.is_empty() {
        message.push_str(&format!("; stderr: {tail}"));
        extra.push(("stderrTail", text(&tail)));
    }
    io_fail(&message, RpcFailureReason::ProcessExited, extra)
}

fn write_failed(error: &std::io::Error, stderr_tail: &str) -> WeftonError {
    let code = match error.kind() {
        std::io::ErrorKind::BrokenPipe => "EPIPE".to_string(),
        kind => format!("{kind:?}"),
    };
    let mut extra = vec![("code", JsonValue::String(code))];
    let mut message = "failed to write to agent stdin".to_string();
    let tail = format_stderr_tail(stderr_tail);
    if !tail.is_empty() {
        message.push_str(&format!("; stderr: {tail}"));
        extra.push(("stderrTail", text(&tail)));
    }
    io_fail(&message, RpcFailureReason::WriteFailed, extra)
}

fn spawn_failed(os_code: Option<&JsonValue>) -> WeftonError {
    let extra = os_code.cloned().map(|code| ("code", code));
    let extra = extra.into_iter().collect();
    io_fail(
        "failed to spawn agent process",
        RpcFailureReason::SpawnFailed,
        extra,
    )
}

fn protocol_error(reason: &str, line: &str) -> WeftonError {
    let clean = sanitize_output_text(line, &SANITIZE);
    let preview: String = clean.chars().take(PREVIEW_CHARS).collect();
    let length = unsigned(line.chars().count() as u64);
    let extra = vec![("length", length), ("preview", JsonValue::String(preview))];
    fail(
        ErrorCode::IoError,
        "invalid JSON-RPC message from agent",
        reason,
        extra,
    )
}

fn reply_error(id: Json, code: i64, message: &str) -> Json {
    let error = serde_json::json!({"code": code, "message": message});
    serde_json::json!({"jsonrpc": "2.0", "id": id, "error": error})
}

fn reply_result(id: Json, result: &JsonValue) -> Json {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "result": to_json(result)})
}

fn rpc_error_field(error: &Json) -> Option<&str> {
    error
        .get("data")
        .and_then(|data| data.get("field"))
        .and_then(Json::as_str)
        .filter(|field| !field.is_empty())
        .or_else(|| {
            let message = error.get("message")?.as_str()?;
            ["missing field `", "unknown field `", "duplicate field `"]
                .into_iter()
                .find_map(|marker| {
                    let (_, suffix) = message.split_once(marker)?;
                    let (field, _) = suffix.split_once('`')?;
                    (!field.is_empty()).then_some(field)
                })
        })
}

/// The typed kind of a JSON-RPC error, from its code and the
/// vendor's `data.code` only. `None` leaves the vendor's message to
/// the word readers. Generic JSON-RPC codes (-32602, -32603) never
/// map: their message (for example "Unknown model") classifies
/// better than the code.
pub(crate) fn json_rpc_failure_class(
    code: Option<i64>,
    data_code: Option<i64>,
) -> Option<FailureClass> {
    if code == Some(-32000) {
        return Some(FailureClass::AuthFailed);
    }
    if let Some(class) = data_code.and_then(http_status_class) {
        return Some(class);
    }
    match code {
        Some(code) if code >= 0 => http_status_class(code),
        _ => None,
    }
}

fn http_status_class(status: i64) -> Option<FailureClass> {
    match status {
        401 | 403 => Some(FailureClass::AuthFailed),
        404 => Some(FailureClass::ModelNotFound),
        400 => Some(FailureClass::BadRequest),
        429 => Some(FailureClass::RateLimited),
        500 | 502 | 504 => Some(FailureClass::ProviderError),
        503 | 529 => Some(FailureClass::Overloaded),
        _ => None,
    }
}

fn without_model_id(message: &str, model_id: &str) -> Option<String> {
    let inside_token =
        |ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':' | '/' | '\\' | '~');
    let mut words = String::new();
    let mut end = 0;
    for (start, matched) in message.match_indices(model_id) {
        let next = start + matched.len();
        let suffix = &message[next..];
        // A trailing period or colon is punctuation; inside an identifier they join it.
        let after = suffix
            .strip_prefix(['.', ':'])
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
            .unwrap_or(suffix);
        if message[..start]
            .chars()
            .next_back()
            .is_some_and(inside_token)
            || after.chars().next().is_some_and(inside_token)
        {
            continue;
        }
        words.push_str(&message[end..start]);
        words.push(' ');
        end = next;
    }
    if end == 0 {
        return None;
    }
    words.push_str(&message[end..]);
    Some(words)
}

fn open_refusal_class(
    method: &str,
    model_option: bool,
    code: Option<i64>,
    data: Option<&Json>,
    message: &str,
    model_id: Option<&str>,
) -> Option<FailureClass> {
    if !matches!(
        method,
        "session/set_model" | "thread/start" | "thread/resume"
    ) && !(method == "session/set_config_option" && model_option)
    {
        return None;
    }
    if matches!(method, "session/set_model" | "session/set_config_option")
        && code == Some(-32000)
        && message
            .trim()
            .eq_ignore_ascii_case("Authentication required")
    {
        return Some(FailureClass::AuthFailed);
    }
    if let Some(data) = data {
        for info in [Some(data), data.get("reason"), data.get("codexErrorInfo")]
            .into_iter()
            .flatten()
        {
            if let Some(class) =
                crate::xport_native_rpc::wire::codex_error_class(&from_json(info.clone()))
            {
                return Some(class);
            }
        }
        for key in ["code", "status", "statusCode", "httpStatusCode"] {
            if let Some(class) = data
                .get(key)
                .and_then(Json::as_i64)
                .and_then(http_status_class)
            {
                return Some(class);
            }
        }
    }
    if let Some(class) = code.and_then(http_status_class) {
        return Some(class);
    }
    let lower = message.to_lowercase();
    let without_id = model_id
        .filter(|id| !id.is_empty())
        .and_then(|id| without_model_id(&lower, &id.to_lowercase()));
    // A provider that names a longer colon-qualified model is not naming
    // the requested short model, even if it also says "model not found".
    let names_other_variant = without_id.is_none()
        && model_id.filter(|id| !id.is_empty()).is_some_and(|id| {
            let id = id.to_lowercase();
            lower.match_indices(&id).any(|(start, matched)| {
                lower[start + matched.len()..]
                    .strip_prefix(':')
                    .and_then(|tail| tail.chars().next())
                    .is_some_and(|ch| !ch.is_whitespace() && !ch.is_control())
            })
        });
    if names_other_variant {
        return None;
    }
    let words = without_id.as_deref().unwrap_or(&lower);
    let other = [
        "effort",
        "reasoning",
        "thinking",
        "session",
        "catalog",
        "file",
        "limit",
        "quota",
        "credit",
        "overloaded",
        "sign in",
        "login",
    ]
    .iter()
    .any(|term| words.contains(term));
    let refusal = [
        "not found",
        "unknown",
        "not supported",
        "not available",
        "does not exist",
        "invalid model",
        "no access",
        "not allowed",
    ]
    .iter()
    .any(|term| words.contains(term));
    let model_before_refusal = words.find("model").is_some_and(|pos| {
        [
            "not found",
            "not supported",
            "not available",
            "does not exist",
            "no access",
            "not allowed",
        ]
        .iter()
        .any(|term| words[pos + 5..].contains(term))
    }) || words.contains("unknown model")
        || words.contains("invalid model");
    if !other && refusal && (without_id.is_some() || model_before_refusal) {
        return Some(FailureClass::ModelNotFound);
    }
    if method == "session/set_model" && code == Some(-32602) && lower.trim().is_empty() {
        return Some(FailureClass::ModelNotFound);
    }
    None
}

fn rpc_error(
    method: &str,
    model_option: bool,
    model_id: Option<&str>,
    error: &Json,
) -> WeftonError {
    let field = |key: &str| error.get(key).cloned().map_or(JsonValue::Null, from_json);
    let mut extra = vec![
        ("method", text(method)),
        ("code", field("code")),
        ("message", field("message")),
    ];
    extra.extend(
        error
            .get("data")
            .cloned()
            .map(|data| ("data", from_json(data))),
    );
    // The one place that keeps code, message and data.code: the
    // notice and the hold read this same record.
    let code = error.get("code").and_then(Json::as_i64);
    let data_code = error
        .get("data")
        .and_then(|data| data.get("code"))
        .and_then(Json::as_i64);
    if let Some(data_code) = data_code {
        extra.push((
            "data_code",
            JsonValue::Number(JsonNumber::from_i64(data_code)),
        ));
    }
    if let Some(class) = open_refusal_class(
        method,
        model_option,
        code,
        error.get("data"),
        error.get("message").and_then(Json::as_str).unwrap_or(""),
        model_id,
    )
    .or_else(|| {
        json_rpc_failure_class(
            code.filter(|code| {
                *code != -32000
                    || !matches!(
                        method,
                        "session/set_model" | "thread/start" | "thread/resume"
                    ) && !(method == "session/set_config_option" && model_option)
            }),
            data_code,
        )
        .filter(|class| {
            !(method == "session/set_config_option"
                && !model_option
                && matches!(class, FailureClass::ModelNotFound))
        })
    }) {
        extra.push(("failure_class", text(class.name())));
    }
    if let Some(field) = rpc_error_field(error) {
        extra.push(("field", text(field)));
    }
    let message = match error
        .get("message")
        .and_then(Json::as_str)
        .filter(|text| !text.is_empty())
    {
        Some(text) => {
            let bounded: String = text.chars().take(4096).collect();
            wefton_foundation::redact::scrub_secrets(
                &bounded,
                &wefton_foundation::redact::held_value_registry(),
            )
        }
        None => format!("agent returned an error for {method}"),
    };
    fail(
        ErrorCode::Unsupported,
        &message,
        RpcFailureReason::JsonRpcError.text(),
        extra,
    )
}

pub(crate) fn from_json(value: Json) -> JsonValue {
    match value {
        Json::Null => JsonValue::Null,
        Json::Bool(flag) => JsonValue::Bool(flag),
        Json::Number(n) => JsonValue::Number(match (n.as_u64(), n.as_i64()) {
            (Some(big), _) => JsonNumber::from_u64(big),
            (None, Some(signed)) => JsonNumber::from_i64(signed),
            (None, None) => JsonNumber::Float(n.as_f64().unwrap_or(0.0)),
        }),
        Json::String(value) => JsonValue::String(value),
        Json::Array(items) => JsonValue::Array(items.into_iter().map(from_json).collect()),
        Json::Object(map) => {
            JsonValue::Object(map.into_iter().map(|(k, v)| (k, from_json(v))).collect())
        }
    }
}

pub(crate) fn to_json(value: &JsonValue) -> Json {
    match value {
        JsonValue::Null => Json::Null,
        JsonValue::Bool(flag) => Json::Bool(*flag),
        JsonValue::Number(JsonNumber::Signed(n)) => Json::from(*n),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Json::from(*n),
        JsonValue::Number(JsonNumber::Float(n)) => {
            serde_json::Number::from_f64(*n).map_or(Json::Null, Json::Number)
        }
        JsonValue::String(value) => Json::String(value.clone()),
        JsonValue::Array(items) => Json::Array(items.iter().map(to_json).collect()),
        JsonValue::Object(map) => {
            Json::Object(map.iter().map(|(k, v)| (k.clone(), to_json(v))).collect())
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn deadline_after(ms: u64) -> Instant {
    let now = Instant::now();
    now.checked_add(Duration::from_millis(ms))
        .unwrap_or_else(|| now + Duration::from_secs(31_536_000))
}

#[derive(Default)]
struct LineDecoder {
    buf: Vec<u8>,
    discarding: bool,
}

impl LineDecoder {
    fn feed(&mut self, chunk: &[u8]) -> Vec<Option<String>> {
        let mut out = Vec::new();
        let mut parts = chunk.split(|b| *b == b'\n').peekable();
        while let Some(part) = parts.next() {
            let ended = parts.peek().is_some();
            if self.discarding {
                self.discarding = !ended;
                continue;
            }
            self.buf.extend_from_slice(part);
            if self.buf.len() > MAX_LINE_BYTES {
                (self.buf, self.discarding) = (Vec::new(), !ended);
                out.push(None);
            } else if ended {
                let bytes = std::mem::take(&mut self.buf);
                let decoded = String::from_utf8_lossy(&bytes);
                let line = decoded.strip_suffix('\r').unwrap_or(decoded.as_ref());
                if !line.trim().is_empty() {
                    out.push(Some(line.to_string()));
                }
            }
        }
        out
    }
}

#[derive(Default)]
struct State {
    next_id: u64,
    ignored: Option<(u64, Option<JsonValue>)>,
    pending: HashMap<u64, (String, bool, Option<String>, mpsc::Sender<Answer>)>,
    notify: Vec<(String, SharedNotify)>,
    requests: HashMap<String, SharedRequest>,
    exit: Option<RpcExit>,
    stdout_done: bool,
    stderr_done: bool,
    stdout_eof: bool,
    stderr_eof: bool,
    stderr_tail: String,
    finalized: bool,
    closing: bool,
    stop: bool,
}

struct StdinState {
    pipe: Option<Box<dyn Write + Send>>,
    in_flight: bool,
    failed: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    process: Arc<dyn ProcessPort>,
    tree: ProcessTreeIdentity,
    options: RpcClientOptions,
    wait_for_stderr_on_exit: bool,
    on_error: Mutex<ErrorObserver>,
    stdin: Mutex<StdinState>,
    stdin_wake: Condvar,
    readers: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn wait<'a>(&self, guard: MutexGuard<'a, State>, limit: Duration) -> MutexGuard<'a, State> {
        let waited = self.wake.wait_timeout(guard, limit);
        waited.unwrap_or_else(PoisonError::into_inner).0
    }

    fn wait_until(&self, until: Instant, ready: impl Fn(&State) -> bool) -> bool {
        let mut guard = self.state();
        while !ready(&guard) {
            let now = Instant::now();
            if now >= until {
                return false;
            }
            guard = self.wait(guard, until - now);
        }
        true
    }

    fn report(&self, error: WeftonError) {
        (*lock(&self.on_error))(error);
    }

    fn deadline(&self, phase: &str, remaining_ms: u64) -> PlatformDeadline {
        PlatformDeadline {
            operation_id: format!("{}-{phase}", self.tree.tree_id),
            phase: phase.to_string(),
            remaining_ms,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        }
    }

    fn close_cancel_ref(&self) -> String {
        if self.state().ignored.is_some() {
            String::new()
        } else {
            format!("rpc-close:{}", self.tree.tree_id)
        }
    }

    fn kill_tree(&self, mode: TreeCloseMode, reason: &str, budget_ms: u64) -> CloseOutcome {
        let request = TreeCloseRequest {
            interface_revision: wefton_contracts::platform_records::interface_revision(),
            schema_version: wefton_contracts::platform_records::schema_version(),
            request_id: format!("{}-close", self.tree.request_id),
            scope: self.tree.scope.clone(),
            reason_code: "rpc_client_close".to_string(),
            tree: self.tree.clone(),
            mode,
            reason: reason.to_string(),
            deadline: self.deadline("close_tree", budget_ms),
            cancel_ref: self.close_cancel_ref(),
        };
        let outcome = self.process.close_tree(&request);
        let dead = [TreeCloseStatus::VerifiedDead, TreeCloseStatus::AlreadyGone];
        if let Ok(done) = &outcome
            && dead.contains(&done.status)
        {
            let exit = RpcExit {
                exit_code: done.exit_code,
                signal: done.signal.clone(),
            };
            let _ = self.state().exit.get_or_insert(exit);
            self.wake.notify_all();
        }
        outcome
    }

    fn finalize(&self, guard: &mut State) {
        guard.finalized = true;
        for (_, (method, _, _, tx)) in guard.pending.drain() {
            let _ = tx.send(Err(end_error(
                &method,
                guard.exit.as_ref(),
                &guard.stderr_tail,
            )));
        }
        self.wake.notify_all();
    }

    fn stream_done(&self, stdout: bool, eof: bool) {
        let mut guard = self.state();
        *(if stdout {
            &mut guard.stdout_done
        } else {
            &mut guard.stderr_done
        }) = true;
        *(if stdout {
            &mut guard.stdout_eof
        } else {
            &mut guard.stderr_eof
        }) = eof;
        drop(guard);
        self.wake.notify_all();
    }

    fn check_writable(&self, method: &str) -> Result<(), WeftonError> {
        let guard = self.state();
        if guard.finalized || guard.exit.is_some() {
            return Err(end_error(method, guard.exit.as_ref(), &guard.stderr_tail));
        }
        match guard.closing {
            true => Err(end_error(method, None, &guard.stderr_tail)),
            false => Ok(()),
        }
    }

    fn send(&self, message: &Json, deadline: Instant) -> Result<(), WeftonError> {
        let timeout_error = || {
            io_fail(
                "failed to write to agent stdin",
                RpcFailureReason::WriteFailed,
                vec![],
            )
        };
        if deadline_after(0) >= deadline {
            return Err(timeout_error());
        }
        let mut state = lock(&self.stdin);
        while state.in_flight && !state.failed {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                state.failed = true;
                self.stdin_wake.notify_all();
                return Err(timeout_error());
            }
            state = self
                .stdin_wake
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if state.failed {
            return Err(timeout_error());
        }
        let Some(mut pipe) = state.pipe.take() else {
            return Err(io_fail(
                "agent stdin is not writable",
                RpcFailureReason::StdinClosed,
                vec![],
            ));
        };
        state.in_flight = true;
        drop(state);
        let mut line = serde_json::to_vec(message).unwrap_or_default();
        line.push(b'\n');
        let (tx, rx) = mpsc::channel();
        if launch("rpc-stdin", move || {
            let result = pipe.write_all(&line).and_then(|()| pipe.flush());
            let _ = tx.send((pipe, result));
        })
        .is_err()
        {
            let mut state = lock(&self.stdin);
            state.failed = true;
            state.in_flight = false;
            self.stdin_wake.notify_all();
            return Err(timeout_error());
        }
        let result = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        let mut state = lock(&self.stdin);
        state.in_flight = false;
        match result {
            Ok((pipe, result)) => {
                if result.is_err() {
                    state.failed = true;
                } else if !state.failed {
                    state.pipe = Some(pipe);
                }
                self.stdin_wake.notify_all();
                drop(state);
                result.map_err(|error| {
                    let method = message
                        .get("method")
                        .and_then(Json::as_str)
                        .unwrap_or("request");
                    let wait_until = Instant::now() + WRITE_EXIT_GRACE;
                    let _ = self.wait_until(wait_until, |s| s.exit.is_some() && s.stderr_done);
                    let guard = self.state();
                    if guard.exit.is_some() {
                        end_error(method, guard.exit.as_ref(), &guard.stderr_tail)
                    } else {
                        write_failed(&error, &guard.stderr_tail)
                    }
                })
            }
            Err(_) => {
                state.failed = true;
                self.stdin_wake.notify_all();
                Err(timeout_error())
            }
        }
    }

    fn close_stdin(&self) {
        let mut state = lock(&self.stdin);
        state.failed = true;
        drop(state.pipe.take());
        self.stdin_wake.notify_all();
    }

    fn handle_line(self: &Arc<Self>, line: &str) {
        let Ok(value) = serde_json::from_str::<Json>(line) else {
            return self.report(protocol_error("malformed_line", line));
        };
        let Json::Object(mut map) = value else {
            return self.report(protocol_error("invalid_message", line));
        };
        if let Some(method) = map.remove("method") {
            let Some(method) = method.as_str() else {
                return self.report(protocol_error("invalid_message", line));
            };
            let params = map.remove("params").map_or(JsonValue::Null, from_json);
            match map.remove("id") {
                None | Some(Json::Null) => self.dispatch_notification(method, &params),
                Some(id) => self.answer_server_request(id, method, params),
            }
        } else if let Some(id) = map.remove("id") {
            self.settle_response(id, map);
        } else {
            self.report(protocol_error("invalid_message", line));
        }
    }

    fn settle_response(&self, id: Json, mut map: serde_json::Map<String, Json>) {
        let entry = id
            .as_u64()
            .and_then(|key| self.state().pending.remove(&key));
        let Some((method, model_option, model_id, tx)) = entry else {
            if let Some((count, last)) = &mut self.state().ignored {
                *count = count.saturating_add(1);
                *last = Some(from_json(id));
                return;
            }
            let extra = vec![("id", from_json(id))];
            let message = "response does not match a pending request";
            return self.report(io_fail(message, RpcFailureReason::UnmatchedResponse, extra));
        };
        let outcome = match map.remove("error").filter(|error| !error.is_null()) {
            Some(error) => Err(rpc_error(
                &method,
                model_option,
                model_id.as_deref(),
                &error,
            )),
            None => Ok(map.remove("result").map_or(JsonValue::Null, from_json)),
        };
        let _ = tx.send(outcome);
    }

    fn dispatch_notification(&self, method: &str, params: &JsonValue) {
        let mut handlers: Vec<SharedNotify> = Vec::new();
        for name in [method, "*"]
            .into_iter()
            .take(if method == "*" { 1 } else { 2 })
        {
            let guard = self.state();
            handlers.extend(
                guard
                    .notify
                    .iter()
                    .filter(|e| e.0 == name)
                    .map(|e| Arc::clone(&e.1)),
            );
        }
        for handler in handlers {
            (*lock(&handler))(params, method);
        }
    }

    fn answer_server_request(self: &Arc<Self>, id: Json, method: &str, params: JsonValue) {
        let handler = self.state().requests.get(method).map(Arc::clone);
        let (shared, method) = (Arc::clone(self), method.to_string());
        let work = move || {
            let result = handler.map(|handler| (*lock(&handler))(&params, method.as_str()));
            let message = match result {
                Some(Ok(value)) => reply_result(id, &value),
                Some(Err(error)) => reply_error(id, -32603, &error.message),
                None => reply_error(id, -32601, &format!("method not found: {method}")),
            };
            if !shared.state().closing
                && let Err(error) =
                    shared.send(&message, deadline_after(shared.options.request_timeout_ms))
            {
                shared.report(error);
            }
        };
        if let Err(error) = launch("rpc-server-request", work) {
            self.report(error);
        }
    }

    fn oversize(&self) {
        let first = !std::mem::replace(&mut self.state().closing, true);
        let limit = unsigned(MAX_LINE_BYTES as u64);
        let error = |method: &str| {
            let extra = vec![("method", text(method)), ("limit", limit.clone())];
            io_fail(
                "agent output line exceeds the limit",
                RpcFailureReason::LineTooLarge,
                extra,
            )
        };
        self.report(error(""));
        for (_, (method, _, _, tx)) in self.state().pending.drain() {
            let _ = tx.send(Err(error(&method)));
        }
        if first {
            let _ = self.kill_tree(
                TreeCloseMode::Cancel,
                "line_too_large",
                tree_kill_bound_ms(),
            );
        }
    }

    fn join_readers(&self, until: Instant) -> bool {
        let Ok(mut readers) = self.readers.try_lock() else {
            return false;
        };
        while readers.iter().any(|reader| !reader.is_finished()) {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        readers.drain(..).all(|reader| reader.join().is_ok())
    }

    fn run_close(&self, mut mode: TreeCloseMode, deadline: &TurnDeadline) -> CloseOutcome {
        self.close_stdin();
        let now = Instant::now();
        let mut reason = "close_cancel";
        if mode == TreeCloseMode::Drain {
            reason = "close_drain";
            let patience = Duration::from_millis(self.options.drain_timeout_ms);
            let wait = patience.min(deadline.expires_at.saturating_duration_since(now));
            if !self.wait_until(now + wait, |s| s.exit.is_some()) {
                (mode, reason) = (TreeCloseMode::Cancel, "drain_timeout");
            }
        }
        let remaining = deadline
            .expires_at
            .saturating_duration_since(Instant::now());
        let budget = match deadline.cleanup_budget.is_zero() {
            true => remaining,
            false => deadline.cleanup_budget,
        };
        let budget_ms = u64::try_from(budget.as_millis()).unwrap_or(u64::MAX);
        let bound = budget_ms.clamp(1, tree_kill_bound_ms());
        let until = deadline_after(bound);
        let stop = TreeCloseRequest {
            interface_revision: wefton_contracts::platform_records::interface_revision(),
            schema_version: wefton_contracts::platform_records::schema_version(),
            request_id: format!("{}-close", self.tree.request_id),
            scope: self.tree.scope.clone(),
            reason_code: "rpc_client_close".into(),
            tree: self.tree.clone(),
            mode: mode.clone(),
            reason: reason.into(),
            deadline: self.deadline("close_tree", bound),
            cancel_ref: self.close_cancel_ref(),
        };
        let two_phase = self.process.stop_for_stream_drain(&stop)?;
        if two_phase
            && (!self.wait_until(until, |s| s.stdout_done && s.stderr_done)
                || !self.join_readers(until))
        {
            let state = self.state();
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "transport reader join timed out".into(),
                details: BTreeMap::from([
                    (
                        "reason".into(),
                        JsonValue::String("reader_join_timeout".into()),
                    ),
                    (
                        "tree_id".into(),
                        JsonValue::String(self.tree.tree_id.clone()),
                    ),
                    ("stdout_done".into(), JsonValue::Bool(state.stdout_done)),
                    ("stderr_done".into(), JsonValue::Bool(state.stderr_done)),
                    ("removal_pending".into(), JsonValue::Bool(true)),
                ]),
            });
        }
        let left = if two_phase {
            u64::try_from(until.saturating_duration_since(Instant::now()).as_millis())
                .unwrap_or(u64::MAX)
        } else {
            bound
        };
        if two_phase && left == 0 {
            return Err(io_fail(
                "close deadline elapsed",
                RpcFailureReason::Timeout,
                vec![],
            ));
        }
        let outcome = self.kill_tree(mode, reason, left);
        if self.state().exit.is_some() {
            let until = deadline_after(exit_flush_grace_ms());
            self.wait_until(until, |s| s.stdout_done && s.stderr_done);
        }
        self.finalize(&mut self.state());
        outcome
    }
}

fn launch_worker(
    name: &str,
    work: impl FnOnce() + Send + 'static,
) -> Result<std::thread::JoinHandle<()>, WeftonError> {
    let builder = std::thread::Builder::new().name(name.to_string());
    let message = "failed to start a worker thread";
    let reason = RpcFailureReason::SpawnFailed;
    builder
        .spawn(work)
        .map_err(|_| io_fail(message, reason, vec![]))
}
fn launch(name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), WeftonError> {
    launch_worker(name, work).map(|_| ())
}

fn start_threads(
    shared: &Arc<Shared>,
    pipes: (Box<dyn Read + Send>, Box<dyn Read + Send>),
    mut on_stderr: StderrObserver,
) -> Result<(), WeftonError> {
    let (mut stdout, mut stderr) = pipes;
    let reader = Arc::clone(shared);
    let stdout_thread = launch_worker("rpc-stdout", move || {
        let mut decoder = LineDecoder::default();
        let eof = pump(&mut *stdout, |bytes| {
            for frame in decoder.feed(bytes) {
                match frame {
                    Some(line) => reader.handle_line(&line),
                    None => reader.oversize(),
                }
            }
        });
        drop(stdout);
        reader.stream_done(true, eof);
    })?;
    lock(&shared.readers).push(stdout_thread);
    let errors = Arc::clone(shared);
    let stderr_thread = launch_worker("rpc-stderr", move || {
        let eof = pump(&mut *stderr, |bytes| {
            let clean = sanitize_output_text(&String::from_utf8_lossy(bytes), &SANITIZE);
            if !clean.is_empty() {
                push_stderr_tail(&mut errors.state().stderr_tail, &clean);
                on_stderr(clean);
            }
        });
        drop(stderr);
        errors.stream_done(false, eof);
    })?;
    lock(&shared.readers).push(stderr_thread);
    let monitor = Arc::clone(shared);
    launch("rpc-exit", move || monitor_exit(&monitor))
}

fn pump(pipe: &mut dyn Read, mut each: impl FnMut(&[u8])) -> bool {
    let mut buf = vec![0_u8; READ_CHUNK];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => return true,
            Ok(count) => each(&buf[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
}

fn monitor_exit(shared: &Arc<Shared>) {
    let mut exited_at: Option<Instant> = None;
    let mut wait_exit_available = true;
    loop {
        let mut guard = shared.state();
        if guard.stop || guard.finalized {
            return;
        }
        if guard.exit.is_some() {
            let since = *exited_at.get_or_insert_with(Instant::now);
            let end = since + Duration::from_millis(exit_flush_grace_ms());
            let now = Instant::now();
            if (guard.stdout_done && (guard.stderr_done || !shared.wait_for_stderr_on_exit))
                || now >= end
            {
                return shared.finalize(&mut guard);
            }
            drop(shared.wait(guard, end - now));
            continue;
        }
        drop(guard);
        let started = Instant::now();
        // The native Linux wait wakes as soon as the pidfd is readable.
        // A longer quiet wait avoids reopening the exit check every 25 ms.
        // The retry delay for ports unable to wait is still EXIT_POLL.
        let deadline = shared.deadline(
            "wait_exit",
            if cfg!(target_os = "linux") { 250 } else { 25 },
        );
        if wait_exit_available {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                shared.process.wait_exit(&shared.tree, &deadline)
            })) {
                Ok(Ok(Some(done))) => {
                    let exit = RpcExit {
                        exit_code: done.exit_code,
                        signal: done.signal,
                    };
                    let _ = shared.state().exit.get_or_insert(exit);
                    shared.wake.notify_all();
                    continue;
                }
                Err(_) => wait_exit_available = false,
                _ => {}
            }
        }
        let guard = shared.state();
        let both_eof = guard.stdout_eof && guard.stderr_eof;
        drop(guard);
        if both_eof {
            let tree = &shared.tree;
            let request = TreeLivenessRequest {
                interface_revision: tree.interface_revision.clone(),
                schema_version: tree.schema_version,
                request_id: tree.request_id.clone(),
                scope: tree.scope.clone(),
                reason_code: "rpc_client_exit".to_string(),
                tree: tree.clone(),
                fresh: true,
                deadline: shared.deadline("check_fresh_identity", 25),
            };
            if let Ok(result) = shared.process.check_fresh_identity(&request)
                && result.status == TreeLivenessStatus::Dead
            {
                let mut state = shared.state();
                let _ = state.exit.get_or_insert(RpcExit {
                    exit_code: None,
                    signal: None,
                });
                drop(state);
                shared.wake.notify_all();
                continue;
            }
        }
        let guard = shared.state();
        if !guard.stop {
            drop(shared.wait(guard, EXIT_POLL.saturating_sub(started.elapsed())));
        }
    }
}

struct StdioRpcClient {
    shared: Arc<Shared>,
}

impl Drop for StdioRpcClient {
    fn drop(&mut self) {
        self.shared.close_stdin();
        self.shared.state().stop = true;
        self.shared.wake.notify_all();
    }
}

fn frame(mut head: Json, params: &JsonValue) -> Json {
    if *params != JsonValue::Null {
        head["params"] = to_json(params);
    }
    head
}

fn request_cancelled(method: &str) -> WeftonError {
    io_fail(
        "request cancelled",
        RpcFailureReason::Closed,
        vec![("method", text(method))],
    )
}

impl StdioRpcClient {
    fn request_inner(
        &self,
        method: &str,
        params: &JsonValue,
        bound: &RequestBound,
        written: &mut dyn FnMut(),
        model_option: bool,
        cancel: Option<&dyn Fn() -> bool>,
    ) -> Answer {
        let shared = &self.shared;
        if method.is_empty() {
            return Err(invalid("method must be a non-empty string"));
        }
        let limit_ms = match bound {
            RequestBound::Default => Some(shared.options.request_timeout_ms),
            RequestBound::Finite(ms) => Some(*ms),
            RequestBound::Outer(_) => None,
        };
        let deadline = match bound {
            RequestBound::Outer(outer) => outer.expires_at,
            _ => deadline_after(limit_ms.unwrap_or(0)),
        };
        if cancel.is_some_and(|cancel| cancel()) {
            return Err(request_cancelled(method));
        }
        shared.check_writable(method)?;
        if Instant::now() >= deadline {
            let mut extra = vec![("method", text(method))];
            extra.extend(limit_ms.map(|ms| ("timeoutMs", unsigned(ms))));
            return Err(io_fail(
                "request timed out",
                RpcFailureReason::Timeout,
                extra,
            ));
        }
        let (tx, rx) = mpsc::channel();
        let mut guard = shared.state();
        guard.next_id += 1;
        let id = guard.next_id;
        let params_json = to_json(params);
        let model_key = match method {
            "session/set_model" => Some("modelId"),
            "session/set_config_option" if model_option => Some("value"),
            "thread/start" | "thread/resume" => Some("model"),
            _ => None,
        };
        let model_id = model_key
            .and_then(|key| params_json.get(key))
            .and_then(Json::as_str)
            .map(str::to_owned);
        guard
            .pending
            .insert(id, (method.to_string(), model_option, model_id, tx));
        drop(guard);
        let head = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Err(error) = shared.send(
            &frame(head, params),
            if cancel.is_some() {
                deadline.min(Instant::now() + Duration::from_secs(1))
            } else {
                deadline
            },
        ) {
            shared.state().pending.remove(&id);
            return Err(error);
        }
        written();
        loop {
            if cancel.is_some_and(|cancel| cancel()) {
                // Keep the pending ID so a response racing cancellation is recognized.
                return Err(request_cancelled(method));
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                break;
            }
            let interval = if cancel.is_some() {
                wait.min(Duration::from_millis(50))
            } else {
                wait
            };
            match rx.recv_timeout(interval) {
                Ok(outcome) => return outcome,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        // One compact request per opened conversation. A late response to
        // that request has a known ID and must not poison the following turn.
        if method == crate::xport_native_rpc::codex::THREAD_COMPACT_START {
            return Err(io_fail(
                "compaction request timed out",
                RpcFailureReason::Timeout,
                vec![("method", text(method))],
            ));
        }
        let removed = shared.state().pending.remove(&id).is_some();
        if !removed && let Ok(late) = rx.recv() {
            return late;
        }
        let mut extra = vec![("method", text(method))];
        extra.extend(limit_ms.map(|ms| ("timeoutMs", unsigned(ms))));
        let message = format!("request {method} timed out");
        Err(io_fail(&message, RpcFailureReason::Timeout, extra))
    }
}

impl RpcChannel for StdioRpcClient {
    fn request(&self, method: &str, params: &JsonValue, bound: &RequestBound) -> Answer {
        self.request_with_receipt(method, params, bound, &mut || {})
    }

    fn use_acp_profile(&self) {
        self.shared.state().ignored.get_or_insert((0, None));
    }

    fn ignored_responses(&self) -> (u64, Option<JsonValue>) {
        self.shared.state().ignored.clone().unwrap_or_default()
    }

    fn request_model_option(
        &self,
        method: &str,
        params: &JsonValue,
        bound: &RequestBound,
    ) -> Answer {
        self.request_inner(method, params, bound, &mut || {}, true, None)
    }
    fn request_with_receipt(
        &self,
        method: &str,
        params: &JsonValue,
        bound: &RequestBound,
        written: &mut dyn FnMut(),
    ) -> Answer {
        self.request_inner(method, params, bound, written, false, None)
    }
    fn request_cancellable(
        &self,
        method: &str,
        params: &JsonValue,
        bound: &RequestBound,
        cancel: &dyn Fn() -> bool,
    ) -> Answer {
        self.request_inner(method, params, bound, &mut || {}, false, Some(cancel))
    }
    fn notify(
        &self,
        method: &str,
        params: &JsonValue,
        bound: &RequestBound,
    ) -> Result<(), WeftonError> {
        if method.is_empty() {
            return Err(invalid("method must be a non-empty string"));
        }
        self.shared.check_writable(method)?;
        let deadline = match bound {
            RequestBound::Default => deadline_after(self.shared.options.request_timeout_ms),
            RequestBound::Finite(ms) => deadline_after(*ms),
            RequestBound::Outer(outer) => outer.expires_at,
        };
        if deadline_after(0) >= deadline {
            return Err(io_fail(
                "notification timed out",
                RpcFailureReason::Timeout,
                vec![("method", text(method))],
            ));
        }
        let head = serde_json::json!({"jsonrpc": "2.0", "method": method});
        self.shared.send(&frame(head, params), deadline)
    }

    fn on_notification(&self, method: &str, handler: NotificationHandler) -> Unsubscribe {
        let shared = Arc::clone(&self.shared);
        let handler: SharedNotify = Arc::new(Mutex::new(handler));
        shared
            .state()
            .notify
            .push((method.to_string(), Arc::clone(&handler)));
        Box::new(move || {
            shared
                .state()
                .notify
                .retain(|e| !Arc::ptr_eq(&e.1, &handler))
        })
    }

    fn on_request(&self, method: &str, handler: RequestHandler) -> Unsubscribe {
        let (shared, method) = (Arc::clone(&self.shared), method.to_string());
        let handler: SharedRequest = Arc::new(Mutex::new(handler));
        shared
            .state()
            .requests
            .insert(method.clone(), Arc::clone(&handler));
        Box::new(move || {
            let mut guard = shared.state();
            if guard
                .requests
                .get(&method)
                .is_some_and(|h| Arc::ptr_eq(h, &handler))
            {
                guard.requests.remove(&method);
            }
        })
    }

    fn exit_status(&self) -> Option<RpcExit> {
        self.shared.state().exit.clone()
    }

    fn end_reason_unreadable(&self) -> bool {
        self.shared.process.end_reason_unreadable(&self.shared.tree)
    }

    fn oom_killed(&self) -> bool {
        self.shared.process.oom_killed(&self.shared.tree)
    }

    fn process_limit(&self) -> Option<wefton_execution_ports::process::ProcessLimitEvidence> {
        self.shared.process.process_limit(&self.shared.tree)
    }

    fn limit_stop_reason(&self) -> Option<wefton_execution_ports::process::LimitStop> {
        self.shared.process.limit_stop_reason(&self.shared.tree)
    }

    fn process_members(&self) -> Option<Vec<(u32, String)>> {
        self.shared
            .process
            .sample_process_members(&self.shared.tree)
    }

    fn wait_exit(&self, deadline: &TurnDeadline) -> Result<RpcExit, WeftonError> {
        let mut guard = self.shared.state();
        loop {
            if let Some(exit) = guard.exit.clone().filter(|_| guard.finalized) {
                return Ok(exit);
            }
            let now = Instant::now();
            if now >= deadline.expires_at {
                let reason = RpcFailureReason::Timeout;
                return Err(io_fail("agent process has not exited", reason, vec![]));
            }
            guard = self.shared.wait(guard, deadline.expires_at - now);
        }
    }

    fn close(&self, mode: TreeCloseMode, deadline: &TurnDeadline) -> CloseOutcome {
        self.shared.state().closing = true;
        self.shared.run_close(mode, deadline)
    }
}

#[cfg(test)]
mod early_exit_stderr_tests {
    use super::*;

    #[test]
    fn end_error_and_write_failed_include_exit_and_scrubbed_bounded_stderr() {
        let secret = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
        let noise = "x".repeat(4096);
        let raw =
            format!("{noise}\nAuthorization: Bearer {secret}\nreal diagnostic: Resource busy\n");
        let exit = RpcExit {
            exit_code: Some(42),
            signal: None,
        };
        let err = end_error("initialize", Some(&exit), &raw);
        assert!(err.message.contains("(exit 42)"), "{}", err.message);
        assert!(
            err.message.contains("real diagnostic: Resource busy"),
            "{}",
            err.message
        );
        assert!(
            !err.message.contains(secret),
            "secret leaked: {}",
            err.message
        );
        assert_eq!(
            err.details.get("exitCode"),
            Some(&JsonValue::Number(JsonNumber::from_i64(42)))
        );
        let tail = match err.details.get("stderrTail") {
            Some(JsonValue::String(s)) => s.clone(),
            other => panic!("missing stderrTail: {other:?}"),
        };
        assert!(tail.len() <= STDERR_TAIL_BYTES, "tail len={}", tail.len());
        assert!(tail.contains("real diagnostic: Resource busy"), "{tail}");
        assert!(!tail.contains(secret), "secret leaked in tail: {tail}");

        let bel = format_stderr_tail("before\x07after");
        assert!(!bel.contains('\x07'), "control chars removed: {bel:?}");
        assert!(bel.contains("before") && bel.contains("after"), "{bel}");

        let werr = write_failed(
            &std::io::Error::from(std::io::ErrorKind::BrokenPipe),
            "boom before prompt\n",
        );
        assert!(
            werr.message.contains("boom before prompt"),
            "{}",
            werr.message
        );
        assert_eq!(
            werr.details.get("stderrTail"),
            Some(&JsonValue::String("boom before prompt".into()))
        );
    }
}

#[cfg(test)]
mod open_refusal_round3_tests {
    use super::*;

    #[test]
    fn requested_model_must_match_the_whole_colon_identifier() {
        assert!(without_model_id("model x:20b not found", "x").is_none());
        assert!(without_model_id("model x:20b not found", "20b").is_none());
        assert!(without_model_id("model x: not found", "x").is_some());
        assert_eq!(
            open_refusal_class(
                "thread/start",
                false,
                Some(-32603),
                None,
                "model x:20b not found",
                Some("x")
            ),
            None
        );
    }

    #[test]
    fn open_refusal_typed_facts_and_model_identity() {
        let cases = [
            (
                "thread/start",
                -32603,
                "model gpt-x not available",
                serde_json::json!({"status":429}),
                Some("gpt-x"),
                Some(FailureClass::RateLimited),
            ),
            (
                "thread/start",
                -32603,
                "model gpt-x not available",
                serde_json::json!({"code":503}),
                Some("gpt-x"),
                Some(FailureClass::Overloaded),
            ),
            (
                "thread/start",
                -32600,
                "model gpt-x not available",
                serde_json::json!({"codexErrorInfo":"usageLimitExceeded"}),
                Some("gpt-x"),
                Some(FailureClass::QuotaExhausted),
            ),
            (
                "thread/resume",
                -32600,
                "model gpt-x not available",
                serde_json::json!({"codexErrorInfo":"serverOverloaded"}),
                Some("gpt-x"),
                Some(FailureClass::Overloaded),
            ),
            (
                "thread/start",
                -32000,
                "Authentication required: model not available until sign in",
                Json::Null,
                Some("gpt-x"),
                None,
            ),
            (
                "session/set_model",
                -32602,
                "model grok-4-fast-reasoning not found",
                Json::Null,
                Some("grok-4-fast-reasoning"),
                Some(FailureClass::ModelNotFound),
            ),
            (
                "thread/start",
                -32603,
                "model catalog file not found",
                Json::Null,
                Some("gpt-x"),
                None,
            ),
            (
                "thread/start",
                -32600,
                "not supported by this model",
                Json::Null,
                Some("gpt-x"),
                None,
            ),
            (
                "session/set_model",
                -32602,
                "invalid thinking level",
                Json::Null,
                Some("gpt-x"),
                None,
            ),
            (
                "session/set_model",
                -32602,
                "",
                Json::Null,
                Some("gpt-x"),
                Some(FailureClass::ModelNotFound),
            ),
        ];
        for (method, code, message, data, id, expected) in cases {
            let actual = open_refusal_class(method, false, Some(code), Some(&data), message, id);
            assert_eq!(actual, expected, "{message}");
        }
        let err = rpc_error(
            "thread/start",
            false,
            Some("gpt-x"),
            &serde_json::json!({"code":-32000,"message":"Authentication required: model not available until sign in"}),
        );
        assert!(!err.details.contains_key("failure_class"));
    }
}
