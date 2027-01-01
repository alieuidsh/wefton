use crate::rpc_client::{RequestBound, RpcChannel};
use crate::xport_native_rpc::codex;
use std::collections::BTreeMap;
use wefton_contracts::turn_contract::{FailureClass, TurnDeadline};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn object(entries: impl IntoIterator<Item = (&'static str, JsonValue)>) -> JsonValue {
    JsonValue::Object(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn protocol_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "Malformed Codex app-server response".into(),
        details: BTreeMap::new(),
    }
}

fn member<'a>(value: &'a JsonValue, key: &str) -> Result<&'a JsonValue, WeftonError> {
    match value {
        JsonValue::Object(map) => map.get(key).ok_or_else(protocol_error),
        _ => Err(protocol_error()),
    }
}

fn string<'a>(value: &'a JsonValue, key: &str) -> Result<&'a str, WeftonError> {
    match member(value, key)? {
        JsonValue::String(value) if !value.is_empty() => Ok(value),
        _ => Err(protocol_error()),
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum CodexEvent {
    Turn {
        thread_id: String,
        turn_id: String,
        status: String,
        completed: bool,
        failure_class: Option<FailureClass>,
        error_message: Option<String>,
        messages: Vec<(String, String)>,
    },
    Text {
        thread_id: String,
        turn_id: String,
        item_id: String,
        delta: String,
    },
    ItemCompleted {
        thread_id: String,
        turn_id: String,
        message: Option<(String, String)>,
    },
}

impl std::fmt::Debug for CodexEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CodexEvent { <redacted> }")
    }
}

/// Every `codexErrorInfo` value of the vendored 0.171.0 schema,
/// mapped to its failure class. `None` when the turn carries no error
/// info at all, when it is null (null is absent), or when the value is
/// unknown; an unknown value keeps its name (bounded) for display.
pub(crate) fn codex_error_class(info: &JsonValue) -> Option<FailureClass> {
    match info {
        JsonValue::Null => None,
        JsonValue::String(code) => Some(match code.as_str() {
            "unauthorized" => FailureClass::AuthFailed,
            "usageLimitExceeded" | "sessionBudgetExceeded" => FailureClass::QuotaExhausted,
            "rateLimitExceeded" => FailureClass::RateLimited,
            "serverOverloaded" | "policyCapacityUnavailable" | "flexUnavailable" => {
                FailureClass::Overloaded
            }
            "modelNotFound" => FailureClass::ModelNotFound,
            "badRequest" | "contextWindowExceeded" => FailureClass::BadRequest,
            "cyberPolicy"
            | "bioPolicy"
            | "misalignmentPolicyViolation"
            | "inferenceHookDenied"
            | "tooManyDenials" => FailureClass::PermissionDenied,
            "internalServerError" | "threadRollbackFailed" | "sandboxError" => {
                FailureClass::ProviderError
            }
            "other" => return None,
            unknown => {
                wefton_foundation::eprintln_clean!(
                    "unknown codexErrorInfo: {}",
                    unknown.chars().take(64).collect::<String>()
                );
                return None;
            }
        }),
        JsonValue::Object(fields) => {
            for variant in [
                "httpConnectionFailed",
                "responseStreamConnectionFailed",
                "responseStreamDisconnected",
                "responseTooManyFailedAttempts",
            ] {
                if let Ok(details) = member(info, variant) {
                    let status =
                        member(details, "httpStatusCode")
                            .ok()
                            .and_then(|code| match code {
                                JsonValue::Number(
                                    wefton_foundation::core_error::JsonNumber::Signed(status),
                                ) => Some(*status),
                                JsonValue::Number(
                                    wefton_foundation::core_error::JsonNumber::Unsigned(status),
                                ) => i64::try_from(*status).ok(),
                                _ => None,
                            });
                    return match status {
                        Some(401) | Some(403) => Some(FailureClass::AuthFailed),
                        Some(404) => Some(FailureClass::ModelNotFound),
                        Some(400) => Some(FailureClass::BadRequest),
                        Some(429) => Some(FailureClass::RateLimited),
                        Some(500) | Some(502) | Some(504) => Some(FailureClass::ProviderError),
                        Some(503) | Some(529) => Some(FailureClass::Overloaded),
                        _ => {
                            wefton_foundation::eprintln_clean!(
                                "unknown codexErrorInfo {variant} status: {}",
                                status.map_or("missing".into(), |s| s.to_string())
                            );
                            None
                        }
                    };
                }
            }
            if member(info, "activeTurnNotSteerable").is_ok() {
                return Some(FailureClass::BadRequest);
            }
            let mut names: Vec<&str> = fields.keys().map(String::as_str).collect();
            names.sort();
            names.truncate(4);
            wefton_foundation::eprintln_clean!(
                "unknown codexErrorInfo shape: {}",
                names.join(",").chars().take(64).collect::<String>()
            );
            None
        }
        _ => {
            wefton_foundation::eprintln_clean!("unknown codexErrorInfo shape: non-string");
            None
        }
    }
}

/// The raw `codexErrorInfo` value for display when the table has no class
/// for it: the string, or the sorted object member names. Bounded, and never
/// classified. `None` when the turn carries no info or it is null.
pub(crate) fn codex_error_info_name(params: &JsonValue) -> Option<String> {
    let info = member(params, "turn")
        .ok()
        .and_then(|turn| member(turn, "error").ok())
        .and_then(|error| member(error, "codexErrorInfo").ok())?;
    match info {
        JsonValue::String(code) if !code.is_empty() => Some(code.chars().take(64).collect()),
        JsonValue::Object(fields) if !fields.is_empty() => {
            let mut names: Vec<&str> = fields.keys().map(String::as_str).collect();
            names.sort();
            names.truncate(4);
            Some(names.join(",").chars().take(64).collect::<String>())
        }
        _ => None,
    }
}

fn turn_failure_class(turn: &JsonValue) -> Option<FailureClass> {
    member(turn, "error")
        .ok()
        .and_then(|error| member(error, "codexErrorInfo").ok())
        .and_then(codex_error_class)
}

fn assistant_message(item: &JsonValue) -> Result<Option<(String, String)>, WeftonError> {
    if !matches!(member(item, "type"), Ok(JsonValue::String(kind)) if kind == "agentMessage") {
        return Ok(None);
    }
    let id = string(item, "id")?.to_owned();
    let JsonValue::String(text) = member(item, "text")? else {
        return Err(protocol_error());
    };
    Ok(Some((id, text.clone())))
}

pub(super) const ITEM_STARTED: &str = "item/started";

pub fn decode_turn_event(method: &str, params: &JsonValue) -> Result<CodexEvent, WeftonError> {
    match method {
        codex::TURN_STARTED | codex::TURN_COMPLETED => {
            let turn = member(params, "turn")?;
            let status = string(turn, "status")?;
            let JsonValue::Array(items) = member(turn, "items")? else {
                return Err(protocol_error());
            };
            if !matches!(
                status,
                "inProgress" | "completed" | "failed" | "interrupted"
            ) || (method == codex::TURN_COMPLETED && status == "inProgress")
                || (method == codex::TURN_STARTED && status != "inProgress")
            {
                return Err(protocol_error());
            }
            let mut messages = Vec::new();
            if method == codex::TURN_COMPLETED {
                for item in items {
                    messages.extend(assistant_message(item)?);
                }
            }
            Ok(CodexEvent::Turn {
                thread_id: string(params, "threadId")?.into(),
                turn_id: string(turn, "id")?.into(),
                status: status.into(),
                completed: method == codex::TURN_COMPLETED,
                failure_class: if status == "failed" {
                    turn_failure_class(turn)
                } else {
                    None
                },
                error_message: if status == "failed" {
                    member(turn, "error")
                        .and_then(|error| string(error, "message"))
                        .ok()
                        .map(str::to_owned)
                } else {
                    None
                },
                messages,
            })
        }
        codex::ITEM_COMPLETED => Ok(CodexEvent::ItemCompleted {
            thread_id: string(params, "threadId")?.into(),
            turn_id: string(params, "turnId")?.into(),
            message: assistant_message(member(params, "item")?)?,
        }),
        codex::ITEM_AGENT_MESSAGE_DELTA => {
            let delta = match member(params, "delta")? {
                JsonValue::String(delta) => delta.clone(),
                _ => return Err(protocol_error()),
            };
            Ok(CodexEvent::Text {
                thread_id: string(params, "threadId")?.into(),
                turn_id: string(params, "turnId")?.into(),
                item_id: string(params, "itemId")?.into(),
                delta,
            })
        }
        _ => Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "Unknown Codex app-server event".into(),
            details: BTreeMap::new(),
        }),
    }
}

pub(crate) enum ObservedCodexEvent {
    Ordinary(CodexEvent),
    Tool {
        thread_id: String,
        turn_id: String,
        item_id: String,
        completed: bool,
        command: Option<String>,
    },
    Activity {
        thread_id: String,
        turn_id: String,
        item_id: String,
    },
    Ignored,
}

pub(crate) fn decode_event_for_progress(
    method: &str,
    params: &JsonValue,
    observe_tools: bool,
) -> Result<ObservedCodexEvent, WeftonError> {
    if observe_tools && matches!(method, ITEM_STARTED | codex::ITEM_COMPLETED) {
        let item = member(params, "item")?;
        if matches!(member(item, "type"), Ok(JsonValue::String(kind)) if matches!(kind.as_str(), "commandExecution" | "fileChange" | "mcpToolCall" | "dynamicToolCall"))
        {
            let id = string(item, "id")?;
            if id.len() > 256 || id.chars().any(char::is_control) {
                return Err(protocol_error());
            }
            return Ok(ObservedCodexEvent::Tool {
                thread_id: string(params, "threadId")?.into(),
                turn_id: string(params, "turnId")?.into(),
                item_id: id.into(),
                completed: method == codex::ITEM_COMPLETED,
                command: if method == ITEM_STARTED
                    && matches!(member(item, "type"), Ok(JsonValue::String(kind)) if kind == "commandExecution")
                {
                    string(item, "command").ok().map(str::to_owned)
                } else {
                    None
                },
            });
        }
        if method == ITEM_STARTED {
            return Ok(ObservedCodexEvent::Ignored);
        }
    }
    if observe_tools
        && matches!(
            method,
            codex::ITEM_COMMAND_EXECUTION_OUTPUT_DELTA
                | codex::ITEM_COMMAND_EXECUTION_TERMINAL_INTERACTION
                | codex::ITEM_FILE_CHANGE_OUTPUT_DELTA
                | codex::ITEM_FILE_CHANGE_PATCH_UPDATED
                | codex::ITEM_MCP_TOOL_CALL_PROGRESS
                | codex::ITEM_REASONING_SUMMARY_TEXT_DELTA
                | codex::ITEM_REASONING_SUMMARY_PART_ADDED
                | codex::ITEM_REASONING_TEXT_DELTA
        )
    {
        let item_id = string(params, "itemId")?;
        if item_id.len() > 256 || item_id.chars().any(char::is_control) {
            return Err(protocol_error());
        }
        return Ok(ObservedCodexEvent::Activity {
            thread_id: string(params, "threadId")?.into(),
            turn_id: string(params, "turnId")?.into(),
            item_id: item_id.into(),
        });
    }
    decode_turn_event(method, params).map(ObservedCodexEvent::Ordinary)
}

pub(crate) fn model_not_found(params: &JsonValue) -> bool {
    member(params, "turn")
        .and_then(|turn| member(turn, "error"))
        .and_then(|error| string(error, "code"))
        == Ok("model_not_found")
}

pub struct CodexWire<'a> {
    channel: &'a dyn RpcChannel,
}

impl<'a> CodexWire<'a> {
    pub fn new(channel: &'a dyn RpcChannel) -> Self {
        Self { channel }
    }

    pub fn initialize(&self, deadline: &TurnDeadline) -> Result<(), WeftonError> {
        let bound = RequestBound::Outer(deadline.clone());
        let params = object([(
            "clientInfo",
            object([
                ("name", text("wefton")),
                ("version", text(env!("CARGO_PKG_VERSION"))),
            ]),
        )]);
        let response = self.channel.request(codex::INITIALIZE, &params, &bound)?;
        for key in ["codexHome", "platformFamily", "platformOs", "userAgent"] {
            string(&response, key)?;
        }
        self.channel.notify("initialized", &JsonValue::Null, &bound)
    }

    pub fn start_thread(
        &self,
        params: &JsonValue,
        deadline: &TurnDeadline,
    ) -> Result<String, WeftonError> {
        if !matches!(params, JsonValue::Object(_)) {
            return Err(protocol_error());
        }
        let result = self.channel.request(
            codex::THREAD_START,
            params,
            &RequestBound::Outer(deadline.clone()),
        )?;
        Ok(string(member(&result, "thread")?, "id")?.into())
    }

    pub fn resume_thread(
        &self,
        thread_id: &str,
        params: &JsonValue,
        deadline: &TurnDeadline,
    ) -> Result<String, WeftonError> {
        if thread_id.is_empty() {
            return Err(protocol_error());
        }
        let JsonValue::Object(mut fields) = params.clone() else {
            return Err(protocol_error());
        };
        fields.insert("threadId".into(), text(thread_id));
        let result = self.channel.request(
            codex::THREAD_RESUME,
            &JsonValue::Object(fields),
            &RequestBound::Outer(deadline.clone()),
        )?;
        Ok(string(member(&result, "thread")?, "id")?.into())
    }

    pub fn start_turn(
        &self,
        thread_id: &str,
        input: &str,
        deadline: &TurnDeadline,
    ) -> Result<String, WeftonError> {
        self.start_turn_with_receipt(thread_id, input, deadline, &mut || {})
    }

    pub(super) fn start_turn_with_receipt(
        &self,
        thread_id: &str,
        input: &str,
        deadline: &TurnDeadline,
        written: &mut dyn FnMut(),
    ) -> Result<String, WeftonError> {
        if thread_id.is_empty() {
            return Err(protocol_error());
        }
        let params = object([
            ("threadId", text(thread_id)),
            (
                "input",
                JsonValue::Array(vec![object([
                    ("type", text("text")),
                    ("text", text(input)),
                ])]),
            ),
        ]);
        let result = self.channel.request_with_receipt(
            codex::TURN_START,
            &params,
            &RequestBound::Outer(deadline.clone()),
            written,
        )?;
        let id = member(&result, "turn")
            .and_then(|turn| string(turn, "id"))
            .map_err(|_| WeftonError {
                code: ErrorCode::Unsupported,
                message: "Transport acceptance is unconfirmed".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("transport_accept_unconfirmed".into()),
                )]
                .into(),
            })?;
        Ok(id.into())
    }

    /// Adds a sentence to the running turn. The runtime refuses it when the
    /// turn named is over or is a kind that takes no input (review, compact).
    pub fn steer(
        &self,
        thread_id: &str,
        turn_id: &str,
        input: &str,
        deadline: &TurnDeadline,
    ) -> Result<(), WeftonError> {
        if thread_id.is_empty() || turn_id.is_empty() {
            return Err(protocol_error());
        }
        let params = object([
            ("threadId", text(thread_id)),
            ("expectedTurnId", text(turn_id)),
            (
                "input",
                JsonValue::Array(vec![object([
                    ("type", text("text")),
                    ("text", text(input)),
                ])]),
            ),
        ]);
        let result = self.channel.request(
            codex::TURN_STEER,
            &params,
            &RequestBound::Outer(deadline.clone()),
        )?;
        match result {
            JsonValue::Object(fields) if fields.contains_key("turnId") => Ok(()),
            _ => Err(protocol_error()),
        }
    }

    pub fn interrupt(
        &self,
        thread_id: &str,
        turn_id: &str,
        deadline: &TurnDeadline,
    ) -> Result<(), WeftonError> {
        if thread_id.is_empty() || turn_id.is_empty() {
            return Err(protocol_error());
        }
        let result = self.channel.request(
            codex::TURN_INTERRUPT,
            &object([("threadId", text(thread_id)), ("turnId", text(turn_id))]),
            &RequestBound::Outer(deadline.clone()),
        )?;
        if !matches!(result, JsonValue::Object(_)) {
            return Err(protocol_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params_with_info(info: JsonValue) -> JsonValue {
        object([(
            "turn",
            object([("error", object([("codexErrorInfo", info)]))]),
        )])
    }

    /// Every `codexErrorInfo` value of the vendored 0.171.0 schema
    /// has its class; an unknown value is no class (and logged).
    #[test]
    fn codex_error_info_values_map_to_classes() {
        use FailureClass as Class;
        for (value, class) in [
            ("unauthorized", Class::AuthFailed),
            ("usageLimitExceeded", Class::QuotaExhausted),
            ("sessionBudgetExceeded", Class::QuotaExhausted),
            ("rateLimitExceeded", Class::RateLimited),
            ("serverOverloaded", Class::Overloaded),
            ("policyCapacityUnavailable", Class::Overloaded),
            ("flexUnavailable", Class::Overloaded),
            ("modelNotFound", Class::ModelNotFound),
            ("badRequest", Class::BadRequest),
            ("contextWindowExceeded", Class::BadRequest),
            ("cyberPolicy", Class::PermissionDenied),
            ("bioPolicy", Class::PermissionDenied),
            ("misalignmentPolicyViolation", Class::PermissionDenied),
            ("inferenceHookDenied", Class::PermissionDenied),
            ("tooManyDenials", Class::PermissionDenied),
            ("internalServerError", Class::ProviderError),
            ("threadRollbackFailed", Class::ProviderError),
            ("sandboxError", Class::ProviderError),
        ] {
            assert_eq!(codex_error_class(&text(value)), Some(class), "{value}");
        }
        // Unknown values and null are no class, kept for display.
        for unknown in [
            text("other"),
            text("frobnicateExceeded"),
            object([("frobnicate", text("x"))]),
            JsonValue::Null,
        ] {
            assert_eq!(codex_error_class(&unknown), None);
        }
        for variant in [
            "httpConnectionFailed",
            "responseStreamConnectionFailed",
            "responseStreamDisconnected",
            "responseTooManyFailedAttempts",
        ] {
            for (status, class) in [
                (401, Class::AuthFailed),
                (403, Class::AuthFailed),
                (404, Class::ModelNotFound),
                (400, Class::BadRequest),
                (429, Class::RateLimited),
                (500, Class::ProviderError),
                (502, Class::ProviderError),
                (504, Class::ProviderError),
                (503, Class::Overloaded),
                (529, Class::Overloaded),
            ] {
                let info = object([(
                    variant,
                    object([(
                        "httpStatusCode",
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            status,
                        )),
                    )]),
                )]);
                assert_eq!(codex_error_class(&info), Some(class), "{variant} {status}");
            }
        }
        let steer = object([(
            "activeTurnNotSteerable",
            object([("turnKind", text("review"))]),
        )]);
        assert_eq!(codex_error_class(&steer), Some(Class::BadRequest));
        assert_eq!(
            codex_error_info_name(&params_with_info(text("frobnicateExceeded"))),
            Some("frobnicateExceeded".into())
        );
        assert_eq!(
            codex_error_info_name(&params_with_info(object([("frobnicate", text("x"))]))),
            Some("frobnicate".into())
        );
        assert_eq!(
            codex_error_info_name(&params_with_info(JsonValue::Null)),
            None
        );
    }

    #[test]
    fn failed_turn_carries_its_error_class() {
        let failed = |info: JsonValue| {
            object([
                ("threadId", text("thread")),
                (
                    "turn",
                    object([
                        ("id", text("turn")),
                        ("items", JsonValue::Array(vec![])),
                        ("status", text("failed")),
                        (
                            "error",
                            object([("message", text("limit hit")), ("codexErrorInfo", info)]),
                        ),
                    ]),
                ),
            ])
        };
        match decode_turn_event(codex::TURN_COMPLETED, &failed(text("usageLimitExceeded"))) {
            Ok(CodexEvent::Turn { failure_class, .. }) => {
                assert_eq!(failure_class, Some(FailureClass::QuotaExhausted));
            }
            other => panic!("failed turn must decode, got {other:?}"),
        }
        let bare = object([
            ("threadId", text("thread")),
            (
                "turn",
                object([
                    ("id", text("turn")),
                    ("items", JsonValue::Array(vec![])),
                    ("status", text("failed")),
                ]),
            ),
        ]);
        match decode_turn_event(codex::TURN_COMPLETED, &bare) {
            Ok(CodexEvent::Turn { failure_class, .. }) => {
                assert_eq!(failure_class, None);
            }
            other => panic!("failed turn must decode, got {other:?}"),
        }
    }

    #[test]
    fn event_decoding_rejects_bad_and_unknown_frames() {
        let valid = object([
            ("threadId", text("thread")),
            (
                "turn",
                object([
                    ("id", text("turn")),
                    ("items", JsonValue::Array(vec![])),
                    ("status", text("completed")),
                ]),
            ),
        ]);
        assert_eq!(
            decode_turn_event(codex::TURN_COMPLETED, &valid),
            Ok(CodexEvent::Turn {
                thread_id: "thread".into(),
                turn_id: "turn".into(),
                status: "completed".into(),
                completed: true,
                failure_class: None,
                error_message: None,
                messages: vec![],
            })
        );
        assert_eq!(
            decode_turn_event(codex::TURN_STARTED, &valid)
                .unwrap_err()
                .code,
            ErrorCode::IoError
        );
        assert_eq!(
            decode_turn_event(codex::TURN_COMPLETED, &JsonValue::Null)
                .unwrap_err()
                .code,
            ErrorCode::IoError
        );
        assert_eq!(
            decode_turn_event("unknown", &valid).unwrap_err().code,
            ErrorCode::Unsupported
        );
    }

    fn activity_params() -> JsonValue {
        object([
            ("threadId", text("thread-1")),
            ("turnId", text("turn-1")),
            ("itemId", text("item-1")),
        ])
    }

    fn assert_activity(method: &str) {
        // Field-level proof (thread/turn/item ids) is in the register and
        // session run-path tests; here we pin that the frame decodes as an
        // activity-classified event rather than ordinary/tool/ignored.
        match decode_event_for_progress(method, &activity_params(), true) {
            Ok(
                ObservedCodexEvent::Ordinary(_)
                | ObservedCodexEvent::Tool { .. }
                | ObservedCodexEvent::Ignored,
            ) => panic!("{method} must decode as Activity, not ordinary/tool/ignored"),
            Ok(_) => {}
            Err(_) => panic!("{method} must decode as Activity, not an error"),
        }
        // Without tool observation the same frame is not an activity event.
        match decode_event_for_progress(method, &activity_params(), false) {
            Ok(
                ObservedCodexEvent::Ordinary(_)
                | ObservedCodexEvent::Tool { .. }
                | ObservedCodexEvent::Ignored,
            )
            | Err(_) => {}
            Ok(_) => panic!("{method} must not decode as Activity when observe_tools is false"),
        }
    }

    #[test]
    fn command_execution_output_delta_decodes_as_activity() {
        assert_activity(codex::ITEM_COMMAND_EXECUTION_OUTPUT_DELTA);
    }

    #[test]
    fn command_execution_terminal_interaction_decodes_as_activity() {
        assert_activity(codex::ITEM_COMMAND_EXECUTION_TERMINAL_INTERACTION);
    }

    #[test]
    fn file_change_output_delta_decodes_as_activity() {
        assert_activity(codex::ITEM_FILE_CHANGE_OUTPUT_DELTA);
    }

    #[test]
    fn file_change_patch_updated_decodes_as_activity() {
        assert_activity(codex::ITEM_FILE_CHANGE_PATCH_UPDATED);
    }

    #[test]
    fn mcp_tool_call_progress_decodes_as_activity() {
        assert_activity(codex::ITEM_MCP_TOOL_CALL_PROGRESS);
    }

    #[test]
    fn reasoning_summary_text_delta_decodes_as_activity() {
        assert_activity(codex::ITEM_REASONING_SUMMARY_TEXT_DELTA);
    }

    #[test]
    fn reasoning_summary_part_added_decodes_as_activity() {
        assert_activity(codex::ITEM_REASONING_SUMMARY_PART_ADDED);
    }

    #[test]
    fn reasoning_text_delta_decodes_as_activity() {
        assert_activity(codex::ITEM_REASONING_TEXT_DELTA);
    }
}
