use super::*;
#[path = "acp_config.rs"]
mod acp_config;
use crate::acp_mcp;
use crate::acp_permission::{self, PermissionAnswer, PermissionGate, ReadRoot, RejectionObserver};
use crate::event_queue::{self, DriverEvent, DriverEventKind, EventQueue};
use crate::rpc_client::{self, RequestBound, RpcChannel, RpcClientOptions, from_json, to_json};
use acp_config::{ConfiguredSession, offered_settings};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::platform_tree_records::{TreeCloseMode, TreeCloseResult, TreeCloseStatus};
use wefton_contracts::steer::{SteerOutcome, SteerRequest, SteerStatus};
use wefton_contracts::turn_contract::*;
use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest, SpawnControls};
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess, TransportPort};
#[cfg(any(test, feature = "test-runtime"))]
use wefton_feature_ports::policy::PolicyService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::{
    HeldValueRegistry, finish_secret_redaction, held_value_registry, redaction_stream,
    register_held_value, scrub_log_event, scrub_secret_chunk,
};

type Result<T> = std::result::Result<T, WeftonError>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    wefton_error(
        code,
        message,
        &BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
        &held_value_registry(),
    )
}

fn deadline(ms: u64) -> TurnDeadline {
    TurnDeadline {
        expires_at: rpc_client::deadline_after(ms),
        cleanup_budget: Duration::from_secs(2),
    }
}

fn ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn active_turn_error() -> WeftonError {
    error(
        ErrorCode::Conflict,
        "ACP session already has an active turn",
        "acp_turn_active",
    )
}

fn refused() -> SteerOutcome {
    SteerOutcome {
        status: SteerStatus::Refused,
        turn_id: None,
    }
}

/// Auth method ids a turn may complete on its own.
/// `cached_token` spends a stored token. Anything else (browser, device,
/// terminal) is a conversation with a person, never started from a turn.
const SELF_AUTH_METHODS: &[&str] = &["cached_token"];

fn advertised_self_auth(initialized: &Value) -> Option<String> {
    initialized["authMethods"].as_array().and_then(|methods| {
        methods.iter().find_map(|method| {
            method["id"]
                .as_str()
                .filter(|id| SELF_AUTH_METHODS.contains(id))
                .map(str::to_owned)
        })
    })
}

fn is_auth_required(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "acp_auth_required")
}

/// The pre-standard ACP steering extension.
const STEERING_METHOD: &str = "_session/steering";

fn steering_supported(initialized: &Value) -> bool {
    initialized["_meta"]["steering"]["supported"].as_bool() == Some(true)
}

#[derive(Default)]
struct SessionState {
    last_update: Option<SystemTime>,
    active: Option<Arc<Turn>>,
}

struct Session {
    queue: Arc<EventQueue<DriverEvent>>,
    state: Mutex<SessionState>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            queue: Arc::new(event_queue::new_event_queue()),
            state: Mutex::default(),
        }
    }
}

#[derive(Default)]
struct TurnState {
    open_tools: BTreeSet<String>,
    prompting: bool,
    written: bool,
    cancelling: bool,
    done: Option<Result<Value>>,
    usage: Option<wefton_contracts::usage_records::TokenCounters>,
    quota_error: Option<Value>,
    /// Every refusal recorded while this turn ran, in order: all of
    /// them are part of the turn's result, whether the turn answers
    /// or not.
    refusals: Vec<acp_permission::PermissionRejection>,
}

/// models and effort levels a session/new (or session/load) answer
/// advertises. This is the ONE list parser: session/new, session/load
/// and discovery (which reads through the same capture) all use it,
/// and the probe script applies the same rule. models come from the
/// `models` list, falling back to the option with the id `model` when
/// the list is absent; effort levels come from the option with the id
/// `reasoning_effort`. An option id is `id`, else the legacy
/// `optionId`; values come from `options`, `values` or `enum`. Each
/// list is de-duplicated in answer order with the current choice
/// first. The live answer rules; the profile numbers are only used
/// before the first answer.
fn session_lists(answer: &Value) -> (Vec<String>, Vec<String>) {
    // capture advertised models for catalog discovery.
    // Spec shape is `models: {availableModels: [...], currentModelId}`
    // (flat array kept as a legacy fallback).
    let rows = answer["models"]["availableModels"]
        .as_array()
        .or_else(|| answer["models"].as_array());
    let mut models: Vec<String> = rows
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    row.as_str().map(str::to_owned).or_else(|| {
                        row.get("modelId")
                            .or_else(|| row.get("id"))
                            .and_then(|v| v.as_str())
                            .map(str::to_owned)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let mut efforts = Vec::new();
    for option in config_options(answer) {
        let id = option
            .get("id")
            .or_else(|| option.get("optionId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if id == "reasoning_effort" {
            efforts.extend(option_values(option));
        } else if id == "model" && models.is_empty() {
            models.extend(option_values(option));
        }
    }
    if let Some(current) = answer["models"]["currentModelId"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        models.retain(|v| v != current);
        models.insert(0, current.to_owned());
    }
    (dedup(models), dedup(efforts))
}

fn config_options(answer: &Value) -> impl Iterator<Item = &Value> {
    ["configOptions", "sessionOptions", "options"]
        .into_iter()
        .filter_map(|key| answer.get(key).and_then(Value::as_array))
        .flat_map(|list| list.iter())
}

/// The selectable values of one config option: `options`, `values`
/// or `enum` entries as `{value}` or plain strings, plus a string
/// `currentValue` so a lone current level still advertises.
fn option_values(option: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["options", "values", "enum"] {
        if let Some(list) = option.get(key).and_then(Value::as_array) {
            out.extend(list.iter().filter_map(|value| {
                value
                    .get("value")
                    .and_then(Value::as_str)
                    .or_else(|| value.as_str())
                    .map(str::to_owned)
            }));
        }
    }
    for key in ["currentValue", "current"] {
        if let Some(value) = option.get(key).and_then(Value::as_str) {
            out.push(value.to_owned());
        }
    }
    out
}

fn dedup(list: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    list.into_iter()
        .filter(|item| seen.insert(item.clone()))
        .collect()
}

fn counters_from_usage(usage: &Value) -> Option<wefton_contracts::usage_records::TokenCounters> {
    let get = |key: &str| usage[key].as_u64();
    if get("inputTokens").is_none() && get("outputTokens").is_none() && get("totalTokens").is_none()
    {
        return None;
    }
    Some(wefton_contracts::usage_records::TokenCounters {
        input_count: get("inputTokens"),
        output_count: get("outputTokens"),
        cache_read_count: get("cachedReadTokens"),
        cache_write_count: get("cachedWriteTokens"),
        total_count: get("totalTokens"),
    })
}

struct Turn {
    id: String,
    publish: bool,
    held: Arc<Mutex<HeldValueRegistry>>,
    queue: Arc<EventQueue<DriverEvent>>,
    state: Mutex<TurnState>,
    changed: Condvar,
}

impl Turn {
    fn emit(&self, session: &Session, kind: DriverEventKind, value: Value) {
        let event = DriverEvent {
            kind,
            turn_id: Some(self.id.clone()),
            data: Some(scrub_log_event(&from_json(value), &lock(&self.held))),
        };
        if self.publish {
            event_queue::push_event(&session.queue, event);
        } else {
            event_queue::push_event(&self.queue, event);
        }
    }

    fn wait<'a>(
        &self,
        state: MutexGuard<'a, TurnState>,
        until: Instant,
    ) -> Result<MutexGuard<'a, TurnState>> {
        let remaining = until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(error(
                ErrorCode::IoError,
                "ACP cancellation deadline elapsed",
                "cancel_timeout",
            ));
        }
        Ok(self
            .changed
            .wait_timeout(state, remaining)
            .unwrap_or_else(|p| p.into_inner())
            .0)
    }
}

type Sessions = Mutex<BTreeMap<String, Arc<Session>>>;

struct Driver {
    client: Box<dyn RpcChannel>,
    held: Arc<Mutex<HeldValueRegistry>>,
    sessions: Arc<Sessions>,
    /// models advertised by session/new, per session id.
    models: Mutex<std::collections::BTreeMap<String, Vec<String>>>,
    /// effort levels advertised by session/new, per session id.
    efforts: Mutex<std::collections::BTreeMap<String, Vec<String>>>,
    usage_sources: Vec<String>,
    sequence: AtomicU64,
    initialize: Mutex<Option<Value>>,
    client_info: Option<ClientInfo>,
    close: Mutex<Option<TreeCloseResult>>,
    handlers: Mutex<Vec<rpc_client::Unsubscribe>>,
}

impl Drop for Driver {
    fn drop(&mut self) {
        for unsubscribe in lock(&self.handlers).drain(..) {
            unsubscribe();
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = self.close(TreeCloseMode::Cancel, &deadline(2_000));
        }));
    }
}

fn update(
    sessions: &Sessions,
    params: Value,
    held: &Mutex<HeldValueRegistry>,
    usage_sources: &[String],
) {
    let Some(id) = params["sessionId"].as_str() else {
        return;
    };
    let Some(session) = lock(sessions).get(id).cloned() else {
        return;
    };
    let update = &params["update"];
    let Some(kind) = update["sessionUpdate"].as_str() else {
        return;
    };
    let mut session_state = lock(&session.state);
    match kind {
        "agent_message_chunk"
        | "agent_thought_chunk"
        | "tool_call"
        | "tool_call_update"
        | "plan"
        | "available_commands_update"
        | "current_mode_update"
        | "config_option_update"
        | "usage_update"
        | "user_message_chunk"
        | "session_info_update" => {}
        _ => return,
    }
    session_state.last_update = Some(SystemTime::now());
    if kind == "usage_update" {
        // only capture from a source the manifest declares.
        if usage_sources.iter().any(|s| s == "usage_update")
            && let Some(counters) = counters_from_usage(&update["usage"])
            && let Some(turn) = &session_state.active
        {
            lock(&turn.state).usage = Some(counters);
        }
        return;
    }
    let Some(turn) = &session_state.active else {
        event_queue::push_event(
            &session.queue,
            DriverEvent {
                kind: DriverEventKind::SessionUpdate,
                turn_id: None,
                data: Some(scrub_log_event(&from_json(params), &lock(held))),
            },
        );
        return;
    };
    let mut state = lock(&turn.state);
    if state.done.is_some() {
        return;
    }
    if matches!(kind, "tool_call" | "tool_call_update")
        && let Some(tool) = update["toolCallId"].as_str()
    {
        match update["status"].as_str() {
            Some("pending" | "in_progress") => {
                state.open_tools.insert(tool.into());
            }
            Some("completed" | "failed" | "cancelled") => {
                state.open_tools.remove(tool);
            }
            None if kind == "tool_call" => {
                state.open_tools.insert(tool.into());
            }
            _ => {}
        }
    }
    turn.emit(&session, DriverEventKind::SessionUpdate, params);
}

fn grok_notification(sessions: &Sessions, params: Value) {
    let Some(id) = params["sessionId"].as_str() else {
        return;
    };
    let Some(session) = lock(sessions).get(id).cloned() else {
        return;
    };
    let update = &params["update"];
    if update["sessionUpdate"] != "turn_completed" || update["stop_reason"] != "rate_limit" {
        return;
    }
    if let Some(turn) = &lock(&session.state).active {
        let mut state = lock(&turn.state);
        if state.prompting && state.done.is_none() {
            state.quota_error = Some(update["error"].clone());
        }
    }
}

pub fn open_acp_driver(
    client: Box<dyn RpcChannel>,
    options: &AcpDriverOptions,
) -> Result<Box<dyn AcpDriver>> {
    Ok(Box::new(PublicDriver(Arc::new(Driver::new(
        client,
        options,
        Arc::new(Mutex::new(held_value_registry())),
    )))))
}

impl Driver {
    fn new(
        client: Box<dyn RpcChannel>,
        options: &AcpDriverOptions,
        held: Arc<Mutex<HeldValueRegistry>>,
    ) -> Self {
        let usage_sources = options.usage_sources.clone();
        client.use_acp_profile();
        let sessions = Arc::new(Sessions::default());
        let updates = sessions.clone();
        let update_held = held.clone();
        let handler_sources = usage_sources.clone();
        let handler = client.on_notification(
            "session/update",
            Box::new(move |params, _| {
                update(&updates, to_json(params), &update_held, &handler_sources)
            }),
        );
        let grok_sessions = sessions.clone();
        let grok = client.on_notification(
            "_x.ai/session_notification",
            Box::new(move |params, _| grok_notification(&grok_sessions, to_json(params))),
        );
        let permissions = client.on_request(
            "session/request_permission",
            Box::new(|params, _| {
                Ok(permission_reply(acp_permission::permission_answer(
                    params,
                    false,
                    &[],
                )))
            }),
        );
        Self {
            client,
            held,
            sessions,
            models: Mutex::default(),
            efforts: Mutex::default(),
            usage_sources,
            sequence: AtomicU64::new(1),
            initialize: Mutex::default(),
            client_info: options.client_info.clone(),
            close: Mutex::default(),
            handlers: Mutex::new(vec![handler, grok, permissions]),
        }
    }

    fn request(&self, method: &str, params: Value, bound: &TurnDeadline) -> Result<Value> {
        self.client
            .request(
                method,
                &from_json(params),
                &RequestBound::Outer(bound.clone()),
            )
            .map(|value| to_json(&value))
            .map_err(|error| self.clean_error(error))
    }

    fn request_model_option(&self, params: Value, bound: &TurnDeadline) -> Result<Value> {
        self.client
            .request_model_option(
                "session/set_config_option",
                &from_json(params),
                &RequestBound::Outer(bound.clone()),
            )
            .map(|value| to_json(&value))
            .map_err(|error| self.clean_error(error))
    }

    fn clean_error(&self, mut error: WeftonError) -> WeftonError {
        if let Some(JsonValue::Number(number)) = error.details.get("code")
            && let Some(code) = number.as_i64()
        {
            match code {
                -32000 => {
                    error.code = ErrorCode::Forbidden;
                    error.message =
                        "ACP authentication error: sign in first / 需要登入：請先登入。".into();
                    error.details.insert(
                        "reason".into(),
                        JsonValue::String("acp_auth_required".into()),
                    );
                }
                -32602 | -32603 => {
                    if let Some(JsonValue::String(message)) = error.details.get("message") {
                        error.message = message.clone();
                    }
                }
                _ => {}
            }
        }
        if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "process_exited")
        {
            error.message = format!("ACP {}", error.message);
        }
        wefton_error(
            error.code,
            &error.message,
            &error.details,
            &lock(&self.held),
        )
    }

    fn initialize(&self, bound: &TurnDeadline) -> Result<Value> {
        let mut initialized = lock(&self.initialize);
        if let Some(result) = &*initialized {
            return Ok(result.clone());
        }
        let mut params =
            json!({"protocolVersion": acp_protocol_version(), "clientCapabilities": {}});
        if let Some(info) = &self.client_info {
            params["clientInfo"] = json!({"name": info.name, "version": info.version});
        }
        let result = match self.request("initialize", params, bound) {
            Ok(result) => result,
            Err(e) => {
                let upstream = match e.details.get("reason") {
                    Some(JsonValue::String(r)) => Some(r.clone()),
                    _ => None,
                };
                if upstream.as_deref() != Some("process_exited")
                    && let Some(sub) =
                        crate::acp_driver::initialize_failure_subreason(upstream.as_deref(), true)
                {
                    return Err(wefton_error(
                        ErrorCode::Unsupported,
                        &format!("ACP not supported [{sub}] / 此 CLI 不支援 ACP。"),
                        &BTreeMap::from([
                            (
                                "reason".into(),
                                JsonValue::String("acp_not_supported".into()),
                            ),
                            ("subreason".into(), JsonValue::String(sub.into())),
                        ]),
                        &lock(&self.held),
                    ));
                }
                return Err(e);
            }
        };
        if result["protocolVersion"].is_null() {
            return Err(error(
                ErrorCode::Unsupported,
                "ACP not supported [no_protocol_version] / 此 CLI 不支援 ACP。",
                "acp_not_supported",
            ));
        }
        if result["protocolVersion"].as_u64() != Some(u64::from(acp_protocol_version())) {
            return Err(error(
                ErrorCode::Incompatible,
                "Unsupported ACP protocol version",
                "acp_protocol_version",
            ));
        }
        *initialized = Some(result.clone());
        Ok(result)
    }

    /// One `session/new` (or `session/load`) with a single non-interactive
    /// re-authentication when the agent asks for it: if
    /// the call fails with -32000 and `initialize` advertised a method id
    /// a turn may complete on its own (`cached_token`), send one
    /// `authenticate` for it and retry the call once. The retry result is
    /// returned as-is, so a dead agent still reports its own failure.
    /// Interactive methods (browser, device, terminal) are never started
    /// from a turn: without an advertised self method the error stands.
    fn open_session_request(
        &self,
        method: &str,
        params: Value,
        bound: &TurnDeadline,
    ) -> Result<Value> {
        match self.request(method, params.clone(), bound) {
            Err(error) if is_auth_required(&error) => {
                let method_id = lock(&self.initialize)
                    .as_ref()
                    .and_then(advertised_self_auth);
                let Some(method_id) = method_id else {
                    return Err(error);
                };
                let _ = self.request("authenticate", json!({"methodId": method_id}), bound);
                self.request(method, params, bound)
            }
            outcome => outcome,
        }
    }

    fn create(
        &self,
        cwd: &Path,
        servers: &[JsonValue],
        resume: Option<&str>,
        bound: &TurnDeadline,
    ) -> Result<String> {
        let cwd = cwd.to_str().ok_or_else(|| {
            error(
                ErrorCode::InvalidInput,
                "ACP cwd must be UTF-8",
                "acp_invalid_cwd",
            )
        })?;
        let mut params = acp_mcp::session_params(cwd, servers, &mut lock(&self.held));
        self.initialize(bound)?;
        if let Some(id) = resume {
            self.register(id)?;
            params["sessionId"] = json!(id);
            match self.open_session_request("session/load", params, bound) {
                Ok(response) => self.capture_lists(id, &response),
                Err(error) => {
                    lock(&self.sessions).remove(id);
                    return Err(error);
                }
            }
            return Ok(id.into());
        }
        let response = self.open_session_request("session/new", params, bound)?;
        let id = response["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                error(
                    ErrorCode::IoError,
                    "ACP did not provide a session ID",
                    "acp_invalid_session",
                )
            })?;
        self.capture_lists(id, &response);
        self.register(id)?;
        Ok(id.into())
    }

    fn capture_lists(&self, id: &str, response: &Value) {
        // Each list is replaced only when the answer advertises it: a
        // session/load answer that carries no models (or no effort
        // option) keeps what session/new advertised instead of wiping
        // it, while a configOptions-only load still lands.
        let (models, efforts) = session_lists(response);
        if !models.is_empty() {
            lock(&self.models).insert(id.to_owned(), models);
        }
        if !efforts.is_empty() {
            lock(&self.efforts).insert(id.to_owned(), efforts);
        }
    }

    fn register(&self, id: &str) -> Result<()> {
        match lock(&self.sessions).entry(id.into()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Arc::new(Session::default()));
                Ok(())
            }
            _ => Err(error(
                ErrorCode::Conflict,
                "ACP session is already open",
                "acp_duplicate_session",
            )),
        }
    }

    fn session(&self, id: &str) -> Result<Arc<Session>> {
        lock(&self.sessions).get(id).cloned().ok_or_else(|| {
            error(
                ErrorCode::NotFound,
                "Unknown ACP session",
                "acp_unknown_session",
            )
        })
    }

    /// Effort levels this driver's session/new advertised. Reads only
    /// the driver's own map: callers on the turn path already hold the
    /// session slot, so reaching back through the transport maps would
    /// deadlock on it.
    /// The model a session offers first: its current one.
    pub(crate) fn current_model(&self, id: &str) -> Option<String> {
        lock(&self.models).get(id)?.first().cloned()
    }

    pub(crate) fn live_efforts(&self, id: &str) -> Vec<String> {
        lock(&self.efforts).get(id).cloned().unwrap_or_default()
    }

    fn begin(&self, session: &Session, id: String, publish: bool) -> Result<Arc<Turn>> {
        let mut state = lock(&session.state);
        if state
            .active
            .as_ref()
            .is_some_and(|turn| lock(&turn.state).done.is_none())
        {
            return Err(active_turn_error());
        }
        let turn = Arc::new(Turn {
            id,
            publish,
            held: self.held.clone(),
            queue: Arc::new(event_queue::new_event_queue()),
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        state.active = Some(turn.clone());
        Ok(turn)
    }

    fn prompt(
        &self,
        session: &Session,
        turn: &Turn,
        id: &str,
        text: &str,
        bound: &TurnDeadline,
        written: &mut dyn FnMut(),
    ) {
        let params =
            from_json(json!({"sessionId": id, "prompt": [{"type": "text", "text": text}]}));
        // The peer can answer before the writer thread delivers its receipt.
        lock(&turn.state).prompting = true;
        let result = self
            .client
            .request_with_receipt(
                "session/prompt",
                &params,
                &RequestBound::Outer(bound.clone()),
                &mut || {
                    lock(&turn.state).written = true;
                    turn.changed.notify_all();
                    written();
                },
            )
            .map(|value| to_json(&value))
            .map_err(|error| self.clean_error(error));
        // Closing the process retires its cgroup and its limit evidence.
        // A memory stop with a live root keeps the prompt's own answer;
        // the transport notes the kill once for the leader after the turn.
        let result = if self.client.exit_status().is_some() {
            crate::captured_child::check_limit_stop_or_note(self.client.limit_stop_reason(), false)
                .and(result)
        } else {
            result
        };
        if result
            .as_ref()
            .is_err_and(|error| error.code == ErrorCode::IoError)
        {
            self.force_close(bound);
        }
        let mut state = lock(&turn.state);
        if state.cancelling
            || result
                .as_ref()
                .is_ok_and(|reply| reply["stopReason"] == "cancelled")
        {
            for tool in std::mem::take(&mut state.open_tools) {
                turn.emit(session, DriverEventKind::SessionUpdate, json!({"sessionId": id, "update": {
                    "sessionUpdate": "tool_call_update", "toolCallId": tool, "status": "cancelled",
                }}));
            }
        }
        let (kind, payload) = match &result {
            Ok(reply) => (DriverEventKind::TurnCompleted, reply.clone()),
            Err(error) => (
                DriverEventKind::TurnFailed,
                json!({"message": error.message, "details": to_json(&JsonValue::Object(error.details.clone()))}),
            ),
        };
        if let Ok(reply) = &result {
            // try each declared result source in turn until one
            // yields valid counters; a missing first source must not mask
            // the second, and valid update counters survive a miss.
            let mut found = None;
            if self.usage_sources.iter().any(|s| s == "result.usage") {
                found = counters_from_usage(&reply["usage"]);
            }
            if found.is_none() && self.usage_sources.iter().any(|s| s == "result._meta.usage") {
                found = counters_from_usage(&reply["_meta"]["usage"]);
            }
            if let Some(counters) = found {
                state.usage = Some(counters);
            }
        }
        turn.emit(session, kind, payload);
        state.done = Some(result);
        event_queue::close_queue(&turn.queue);
        turn.changed.notify_all();
    }

    fn cancel_turn(&self, id: &str, turn: &Turn, bound: &TurnDeadline) -> Result<()> {
        let until = bound
            .expires_at
            .min(rpc_client::deadline_after(cancellation_ack_bound_ms()));
        let result = (|| {
            let mut state = lock(&turn.state);
            while !state.written && state.done.is_none() {
                state = turn.wait(state, until)?;
            }
            if state.done.is_none() && !state.cancelling {
                state.cancelling = true;
                drop(state);
                self.client.notify(
                    "session/cancel",
                    &from_json(json!({"sessionId": id})),
                    &RequestBound::Outer(TurnDeadline {
                        expires_at: until,
                        ..bound.clone()
                    }),
                )?;
                state = lock(&turn.state);
            }
            while state.done.is_none() {
                state = turn.wait(state, until)?;
            }
            match state.done.as_ref() {
                Some(Ok(reply)) if reply["stopReason"] == "cancelled" => Ok(()),
                Some(Err(error)) => Err(error.clone()),
                _ => Err(error(
                    ErrorCode::InvalidTransition,
                    "ACP turn was not cancelled",
                    "acp_turn_not_cancelled",
                )),
            }
        })();
        if result
            .as_ref()
            .is_err_and(|err| err.code == ErrorCode::IoError)
        {
            self.force_close(bound);
        }
        result
    }

    /// Steer a sentence into the running turn through the `_session/steering`
    /// extension. Only agents whose `initialize` advertises
    /// `_meta.steering.supported` are ever sent the call; the transport
    /// additionally honors the manifest steer switch. The call opts into
    /// `idleBehavior: promptRequired`, so an idle agent answers
    /// `promptRequired` and starts nothing: the sentence stays queued for
    /// the next turn. Only `injected` (or `startedNewTurn`) consumes it.
    fn steer_turn(&self, request: &SteerRequest, bound: &TurnDeadline) -> Result<SteerOutcome> {
        let id = request.runtime_session_id.as_str();
        let not_active = |turn: Option<String>| SteerOutcome {
            status: SteerStatus::NotActive,
            turn_id: turn,
        };
        let Ok(session) = self.session(id) else {
            return Ok(refused());
        };
        if !lock(&self.initialize)
            .as_ref()
            .is_some_and(steering_supported)
        {
            return Ok(refused());
        }
        let active = lock(&session.state)
            .active
            .clone()
            .filter(|turn| lock(&turn.state).done.is_none());
        if request.expected_turn_id.is_some()
            && !wefton_contracts::steer::matches_active_turn(
                request.expected_turn_id.as_deref(),
                active.as_ref().map(|turn| turn.id.as_str()),
            )
        {
            return Ok(not_active(active.as_ref().map(|turn| turn.id.clone())));
        }
        let reply = match self.request(
            STEERING_METHOD,
            json!({
                "sessionId": id,
                "prompt": [{"type": "text", "text": request.text}],
                "_meta": {"steering": {"idleBehavior": "promptRequired"}},
            }),
            bound,
        ) {
            Ok(reply) => reply,
            Err(_) => return Ok(refused()),
        };
        match reply["outcome"].as_str() {
            Some("injected" | "startedNewTurn") => Ok(SteerOutcome {
                status: SteerStatus::Accepted,
                turn_id: active.map(|turn| turn.id.clone()),
            }),
            Some("promptRequired") => Ok(not_active(None)),
            _ => Ok(refused()),
        }
    }
}

impl Driver {
    fn force_close(&self, bound: &TurnDeadline) {
        let fallback;
        let bound = if bound.cleanup_budget.is_zero() {
            fallback = deadline(2_000);
            &fallback
        } else {
            bound
        };
        let _ = self.close(TreeCloseMode::Cancel, bound);
    }

    fn close(&self, mode: TreeCloseMode, bound: &TurnDeadline) -> Result<TreeCloseResult> {
        let mut closed = lock(&self.close);
        if let Some(result) = &*closed {
            return Ok(result.clone());
        }
        let result = self.client.close(mode, bound)?;
        if verified(&result) {
            *closed = Some(result.clone());
        }
        Ok(result)
    }

    fn install_permissions(
        &mut self,
        gate: PermissionGate,
        roots: Vec<ReadRoot>,
        observer: Arc<RejectionObserver>,
        runtime_id: String,
        sandboxed: bool,
        no_ask_launch_switch: bool,
    ) {
        let held = self.held.clone();
        let sessions = self.sessions.clone();
        lock(&self.handlers).push(self.client.on_request(
            "session/request_permission",
            Box::new(move |params, _| {
                let wire = to_json(params);
                let known = wire["sessionId"]
                    .as_str()
                    .is_some_and(|id| lock(&sessions).contains_key(id));
                let allowed = sandboxed || (known && acp_permission::gated_allow(&gate));
                let roots = if known { roots.as_slice() } else { &[] };
                let (answer, special) = if sandboxed {
                    let decided = acp_permission::sandbox_permission_decision(params, known);
                    if no_ask_launch_switch && decided.1.is_none() {
                        wefton_foundation::eprintln_clean!(
                            "acp_permission_allow_once_net runtime={runtime_id} note=vendor_still_asks"
                        );
                    }
                    decided
                } else {
                    acp_permission::permission_decision(params, known, allowed, roots)
                };
                let rejection = match special {
                    Some(reason) => Some(acp_permission::PermissionRejection {
                        runtime_id: runtime_id.clone(),
                        kind: String::new(),
                        title: String::new(),
                        raw_input_keys: Vec::new(),
                        reason,
                    }),
                    _ => acp_permission::permission_rejection(params, allowed, roots, &lock(&held))
                        .map(|mut r| {
                            r.runtime_id = runtime_id.clone();
                            r
                        }),
                };
                if let Some(rejection) = rejection {
                    // Stamp the running turn: every refusal is part of
                    // the turn's result, whatever the turn does next.
                    let active = wire["sessionId"]
                        .as_str()
                        .and_then(|id| lock(&sessions).get(id).cloned())
                        .and_then(|session| lock(&session.state).active.clone());
                    if let Some(turn) = active {
                        lock(&turn.state).refusals.push(rejection.clone());
                    }
                    observer(rejection);
                }
                Ok(permission_reply(answer))
            }),
        ));
    }
}

fn permission_reply(answer: PermissionAnswer) -> JsonValue {
    from_json(json!({"outcome": match answer {
        PermissionAnswer::Selected { option_id } => json!({"outcome": "selected", "optionId": option_id}),
        PermissionAnswer::Cancelled => json!({"outcome": "cancelled"}),
    }}))
}

fn verified(result: &TreeCloseResult) -> bool {
    matches!(
        result.status,
        TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
    )
}

include!("acp_public_driver.rs");

include!("acp_transport.rs");
include!("acp_open.rs");

#[cfg(test)]
mod session_lists_tests {
    use super::{dedup, session_lists};
    use serde_json::json;

    #[test]
    fn copilot_answer_yields_models_and_effort_levels() {
        // Real Copilot session/new shape: 18
        // models with `auto` twice, a model option, and a 5-level
        // reasoning_effort option.
        let answer = json!({
            "sessionId": "s1",
            "models": {
                "availableModels": [
                    {"modelId": "auto"},
                    {"modelId": "auto"},
                    {"modelId": "claude-sonnet-5.5"},
                ],
                "currentModelId": "claude-sonnet-5.5",
            },
            "configOptions": [
                {
                    "optionId": "model",
                    "currentValue": "claude-sonnet-5.5",
                    "values": [
                        {"value": "auto"},
                        {"value": "claude-sonnet-5.5"},
                    ],
                },
                {
                    "optionId": "reasoning_effort",
                    "currentValue": "medium",
                    "values": [
                        {"value": "minimal"},
                        {"value": "low"},
                        {"value": "medium"},
                        {"value": "high"},
                        {"value": "xhigh"},
                    ],
                },
            ],
        });
        let (models, efforts) = session_lists(&answer);
        assert_eq!(models, ["claude-sonnet-5.5", "auto"]);
        assert_eq!(efforts, ["minimal", "low", "medium", "high", "xhigh"]);
    }

    #[test]
    fn model_option_backfills_missing_models_list() {
        let answer = json!({
            "sessionId": "s1",
            "configOptions": [
                {
                    "optionId": "model",
                    "options": ["m-a", "m-b"],
                },
            ],
        });
        let (models, efforts) = session_lists(&answer);
        assert_eq!(models, ["m-a", "m-b"]);
        assert!(efforts.is_empty());
    }

    #[test]
    fn lone_current_level_still_advertises() {
        let answer = json!({
            "sessionId": "s1",
            "models": {"availableModels": [{"modelId": "m-a"}]},
            "configOptions": [
                {"optionId": "reasoning_effort", "currentValue": "high"},
            ],
        });
        let (models, efforts) = session_lists(&answer);
        assert_eq!(models, ["m-a"]);
        assert_eq!(efforts, ["high"]);
    }

    #[test]
    fn grok_answer_carries_no_effort_option() {
        let answer = json!({
            "sessionId": "s1",
            "models": {
                "availableModels": [
                    {"modelId": "grok-4.7"},
                    {"modelId": "grok-4.6"},
                ],
                "currentModelId": "grok-4.7",
            },
            "configOptions": [
                {
                    "optionId": "model",
                    "currentValue": "grok-4.7",
                    "values": [{"value": "grok-4.7"}, {"value": "grok-4.6"}],
                },
            ],
        });
        let (models, efforts) = session_lists(&answer);
        assert_eq!(models, ["grok-4.7", "grok-4.6"]);
        assert!(efforts.is_empty());
    }

    #[test]
    fn dedup_keeps_answer_order() {
        assert_eq!(
            dedup(vec!["b".into(), "a".into(), "b".into(), "c".into()]),
            vec!["b".to_owned(), "a".to_owned(), "c".to_owned()]
        );
    }

    #[test]
    fn standard_id_beats_legacy_option_id() {
        // Standard ACP `SessionConfigOption`
        // carries `id` (`optionId` belongs to `PermissionOption`).
        let answer = json!({
            "sessionId": "s1",
            "configOptions": [{
                "id": "reasoning_effort",
                "currentValue": "medium",
                "options": [{"value": "low"}, {"value": "high"}],
            }],
        });
        let (_, efforts) = session_lists(&answer);
        assert_eq!(efforts, ["low", "high", "medium"]);
        // Both spellings present: `id` rules.
        let answer = json!({
            "sessionId": "s1",
            "configOptions": [{
                "id": "reasoning_effort",
                "optionId": "unrelated",
                "values": [{"value": "low"}],
            }],
        });
        let (_, efforts) = session_lists(&answer);
        assert_eq!(efforts, ["low"]);
    }

    #[test]
    fn enum_values_advertise_like_values_and_options() {
        let answer = json!({
            "sessionId": "s1",
            "configOptions": [{
                "id": "reasoning_effort",
                "enum": ["low", "high"],
            }],
        });
        let (_, efforts) = session_lists(&answer);
        assert_eq!(efforts, ["low", "high"]);
    }

    #[test]
    fn recorded_copilot_session_new_yields_models_and_effort_levels() {
        let bytes = include_str!("../tests/it/fixtures/realacp/copilot-session-new.json");
        let answer: serde_json::Value = serde_json::from_str(bytes).unwrap();
        let (models, efforts) = session_lists(&answer["result"]);
        assert_eq!(
            models,
            [
                "claude-sonnet-5.5",
                "auto",
                "claude-sonnet-5",
                "claude-haiku-5.5",
                "claude-haiku-4.5",
                "gpt-6.1-terra",
                "gpt-6-luna",
                "gpt-5.6-luna",
                "gpt-5.3-codex",
                "mai-code-2",
                "mai-code-2-flash",
                "gemini-4-hydrogen",
                "grok-4.7",
                "claude-sonnet-5.6",
                "gemini-helium",
                "kimi-k3.1-pro",
                "mai-code-2.1",
            ]
        );
        assert_eq!(efforts, ["minimal", "low", "medium", "high", "xhigh"]);
    }

    #[test]
    fn recorded_grok_session_new_carries_no_effort_option() {
        let bytes = include_str!("../tests/it/fixtures/realacp/grok-session-new.json");
        let answer: serde_json::Value = serde_json::from_str(bytes).unwrap();
        let (models, efforts) = session_lists(&answer["result"]);
        assert_eq!(models, ["grok-4.7", "grok-4.6", "composer-2.5", "grok-4.5"]);
        assert!(efforts.is_empty());
    }
}
