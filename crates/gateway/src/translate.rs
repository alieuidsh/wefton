//! Anthropic <-> OpenAI translation for chat/messages.
//!
//! The gateway serves a client-facing wire format ([`ApiFormat`]) from an
//! upstream that speaks the other format. This module converts non-streaming
//! requests and responses; [`crate::translate_stream`] converts SSE streams.
//!
//! Rules: unknown or unmappable fields are dropped and counted
//! ([`Translated::dropped_fields`); the count is logged and, for translated
//! non-streaming responses, returned in the `x-wefton-dropped-fields`
//! header. Nothing is guessed: a structurally invalid message, tool call or
//! response is a [`TranslateError`] and the caller fails over to the next
//! upstream. Required envelope fields with no upstream equivalent (response
//! `id`, chunk `created`) are passed through when present and synthesised
//! with a `wefton` prefix otherwise.

use crate::config::ApiFormat;
use serde_json::Value;
use std::fmt;

mod anthropic_requests;
mod openai_requests;
mod responses;

pub use anthropic_requests::anthropic_request_to_openai;
pub use openai_requests::openai_request_to_anthropic;
pub use responses::{anthropic_response_to_openai, openai_response_to_anthropic};

/// Anthropic requires `max_tokens`; an OpenAI request may omit it. The
/// default is documented, fixed and covered by a test; it is not derived
/// from the request.
pub const DEFAULT_ANTHROPIC_MAX_TOKENS: u64 = 1024;

/// A converted value plus the number of dropped unknown/unmappable fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translated {
    pub value: Value,
    pub dropped_fields: u64,
}

/// The value cannot be converted without guessing. The caller treats this
/// as "this upstream cannot serve the request" and fails over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslateError {
    pub message: String,
}

impl TranslateError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for TranslateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TranslateError {}

#[derive(Default)]
struct Counter(u64);

impl Counter {
    fn bump(&mut self) {
        self.dropped_add(1);
    }

    fn dropped_add(&mut self, n: u64) {
        self.0 += n;
    }
}

fn synthesized_id(prefix: &str) -> String {
    format!("{}-wefton-{:016x}", prefix, rand::random::<u64>())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Map an OpenAI `finish_reason` to an Anthropic `stop_reason`.
pub fn anthropic_stop_reason(finish_reason: Option<&str>) -> &'static str {
    match finish_reason {
        Some("length") | Some("model_context_window_exceeded") => "max_tokens",
        Some("tool_calls") | Some("function_call") => "tool_use",
        Some("content_filter") => "refusal",
        Some("stop") | Some("stop_sequence") | Some("pause_turn") | Some("refusal") | None => {
            "end_turn"
        }
        // Unknown values map to the neutral end-of-turn rather than passing
        // an unrecognised reason to a strict client.
        Some(_) => "end_turn",
    }
}

/// Map an Anthropic `stop_reason` to an OpenAI `finish_reason`.
pub fn openai_finish_reason(stop_reason: Option<&str>) -> &'static str {
    match stop_reason {
        Some("max_tokens") => "length",
        Some("model_context_window_exceeded") => "length",
        Some("tool_use") => "tool_calls",
        Some("end_turn") | Some("stop_sequence") | Some("pause_turn") | Some("refusal") | None => {
            "stop"
        }
        Some(_) => "stop",
    }
}

fn object(body: &Value) -> Result<&serde_json::Map<String, Value>, TranslateError> {
    body.as_object()
        .ok_or_else(|| TranslateError::new("request body must be a JSON object"))
}

fn str_field<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(|v| v.as_str())
}

fn u64_field(obj: &serde_json::Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key).and_then(|v| v.as_u64())
}

/// Count every key outside the known set: nested unknown fields are
/// dropped and counted exactly like top-level ones.
fn count_unknown_keys(obj: &serde_json::Map<String, Value>, known: &[&str], counter: &mut Counter) {
    for (key, _) in obj.iter() {
        if !known.contains(&key.as_str()) {
            counter.bump();
        }
    }
}

/// Collect the text of OpenAI `content` (string or parts array). Non-text
/// parts are dropped and counted by the caller-provided hook.
fn openai_content_text(content: &Value, counter: &mut Counter) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                let is_text = part.get("type").and_then(|t| t.as_str()) == Some("text");
                if is_text {
                    if let Some(obj) = part.as_object() {
                        count_unknown_keys(obj, &["type", "text"], counter);
                    }
                }
                let text = part
                    .get("text")
                    .and_then(|t| t.as_str())
                    .filter(|_| is_text);
                match text {
                    Some(text) => out.push_str(text),
                    None => counter.bump(),
                }
            }
            out
        }
        _ => String::new(),
    }
}

/// Translate a request from the client format to the upstream format. The
/// caller passes the already model-rewritten client body.
pub fn translate_request(
    body: &Value,
    from: ApiFormat,
    to: ApiFormat,
) -> Result<Translated, TranslateError> {
    match (from, to) {
        (ApiFormat::Openai, ApiFormat::Anthropic) => openai_request_to_anthropic(body),
        (ApiFormat::Anthropic, ApiFormat::Openai) => anthropic_request_to_openai(body),
        _ => Ok(Translated {
            value: body.clone(),
            dropped_fields: 0,
        }),
    }
}

/// Translate a non-streaming response from the upstream format back to the
/// client format.
pub fn translate_response(
    body: &Value,
    from: ApiFormat,
    to: ApiFormat,
) -> Result<Translated, TranslateError> {
    match (from, to) {
        (ApiFormat::Anthropic, ApiFormat::Openai) => anthropic_response_to_openai(body),
        (ApiFormat::Openai, ApiFormat::Anthropic) => openai_response_to_anthropic(body),
        _ => Ok(Translated {
            value: body.clone(),
            dropped_fields: 0,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_openai_request_converts_system_messages_tools_and_counts_drops() {
        let body = json!({
            "model": "route",
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "developer", "content": "and kind"},
                {"role": "user", "content": "what is 2+2?"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "add", "arguments": "{\"a\":2,\"b\":2}"}},
                    {"id": "call_2", "type": "function",
                     "function": {"name": "mul", "arguments": "{\"a\":2,\"b\":3}"}},
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "4"},
                {"role": "tool", "tool_call_id": "call_2", "content": "6"},
            ],
            "max_tokens": 64,
            "stop": "END",
            "temperature": 0.5,
            "top_p": 0.9,
            "tools": [
                {"type": "function",
                 "function": {"name": "add", "description": "add two numbers",
                             "parameters": {"type": "object"}}},
            ],
            "tool_choice": "auto",
            "parallel_tool_calls": false,
            "seed": 7,
            "response_format": {"type": "json_object"},
        });
        let out = openai_request_to_anthropic(&body).unwrap();
        // seed + response_format are the only drops.
        assert_eq!(out.dropped_fields, 2);
        let v = out.value;
        assert_eq!(v["model"], "route");
        assert_eq!(v["system"], "be brief\nand kind");
        assert_eq!(v["max_tokens"], 64);
        assert_eq!(v["stop_sequences"], json!(["END"]));
        assert_eq!(v["temperature"], 0.5);
        assert_eq!(v["top_p"], 0.9);
        // Anthropic carries the flag inside tool_choice, not top-level.
        assert!(v.get("disable_parallel_tool_use").is_none());
        assert_eq!(
            v["tool_choice"],
            json!({"type": "auto", "disable_parallel_tool_use": true})
        );
        assert_eq!(
            v["tools"],
            json!([{"name": "add", "description": "add two numbers",
                    "input_schema": {"type": "object"}}])
        );
        let messages = v["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"], "what is 2+2?");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"][0]["type"], "tool_use");
        assert_eq!(messages[1]["content"][0]["id"], "call_1");
        assert_eq!(messages[1]["content"][0]["input"], json!({"a": 2, "b": 2}));
        assert_eq!(messages[1]["content"][1]["name"], "mul");
        // The two tool results merged into one user message (Anthropic
        // forbids adjacent same-role messages).
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"].as_array().unwrap().len(), 2);
        assert_eq!(messages[2]["content"][0]["tool_use_id"], "call_1");
        assert_eq!(messages[2]["content"][1]["content"], "6");
    }

    #[test]
    fn test_openai_request_defaults_max_tokens_and_counts_unknowns() {
        let body = json!({
            "model": "route",
            "messages": [{"role": "user", "content": "hi"}],
            "n": 1,
            "user": "alice",
        });
        let out = openai_request_to_anthropic(&body).unwrap();
        assert_eq!(out.value["max_tokens"], DEFAULT_ANTHROPIC_MAX_TOKENS);
        assert_eq!(out.dropped_fields, 2);

        let body = json!({
            "model": "route",
            "messages": [{"role": "user", "content": "hi"}],
            "max_completion_tokens": 12,
        });
        let out = openai_request_to_anthropic(&body).unwrap();
        assert_eq!(out.value["max_tokens"], 12);
        assert_eq!(out.dropped_fields, 0);
    }

    #[test]
    fn test_openai_request_rejects_what_it_cannot_map() {
        let no_model = json!({"messages": []});
        assert!(openai_request_to_anthropic(&no_model).is_err());

        let bad_role = json!({
            "model": "m",
            "messages": [{"role": "function", "name": "f", "content": "x"}],
        });
        assert!(openai_request_to_anthropic(&bad_role).is_err());

        let bad_args = json!({
            "model": "m",
            "messages": [{"role": "assistant", "content": null, "tool_calls": [
                {"id": "c", "type": "function",
                 "function": {"name": "f", "arguments": "not-json{"}},
            ]}],
        });
        let err = openai_request_to_anthropic(&bad_args).unwrap_err();
        assert!(err.to_string().contains("arguments"), "got: {err}");

        let nameless_tool = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"type": "function", "function": {"parameters": {}}}],
        });
        assert!(openai_request_to_anthropic(&nameless_tool).is_err());
    }

    #[test]
    fn test_anthropic_request_converts_system_tool_results_and_parallel_calls() {
        let body = json!({
            "model": "route",
            "system": "be brief",
            "messages": [
                {"role": "user", "content": "what is 2+2 and 2*3?"},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "let me add"},
                    {"type": "tool_use", "id": "call_1", "name": "add",
                     "input": {"a": 2, "b": 2}},
                    {"type": "tool_use", "id": "call_2", "name": "mul",
                     "input": {"a": 2, "b": 3}},
                ]},
                {"role": "user", "content": [
                    {"type": "text", "text": "results:"},
                    {"type": "tool_result", "tool_use_id": "call_1", "content": "4"},
                    {"type": "tool_result", "tool_use_id": "call_2",
                     "content": "6", "is_error": false},
                ]},
            ],
            "max_tokens": 64,
            "stop_sequences": ["END"],
            "tools": [{"name": "add", "input_schema": {"type": "object"}}],
            "tool_choice": {"type": "tool", "name": "add"},
            "top_k": 5,
        });
        let out = anthropic_request_to_openai(&body).unwrap();
        // top_k + is_error are the only drops.
        assert_eq!(out.dropped_fields, 2);
        let v = out.value;
        let messages = v["messages"].as_array().unwrap();
        assert_eq!(
            messages[0],
            json!({"role": "system", "content": "be brief"})
        );
        assert_eq!(messages[1]["content"], "what is 2+2 and 2*3?");
        assert_eq!(messages[2]["content"], "let me add");
        assert_eq!(messages[2]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(messages[2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(
            messages[2]["tool_calls"][0]["function"]["arguments"],
            r#"{"a":2,"b":2}"#
        );
        // One Anthropic user message became two tool messages plus the
        // user text: tool results directly follow their assistant call,
        // which OpenAI upstreams require.
        assert_eq!(
            messages[3],
            json!({"role": "tool", "tool_call_id": "call_1", "content": "4"})
        );
        assert_eq!(messages[4]["tool_call_id"], "call_2");
        assert_eq!(messages[5]["content"], "results:");
        assert_eq!(v["max_tokens"], 64);
        assert_eq!(v["stop"], json!(["END"]));
        assert_eq!(v["tool_choice"]["function"]["name"], "add");
        assert_eq!(v["tools"][0]["function"]["name"], "add");
    }

    #[test]
    fn test_anthropic_response_converts_text_parallel_calls_and_usage() {
        let body = json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "upstream-a",
            "content": [
                {"type": "text", "text": "two calls"},
                {"type": "tool_use", "id": "call_1", "name": "add", "input": {"a": 1}},
                {"type": "tool_use", "id": "call_2", "name": "mul", "input": {"a": 2}},
                {"type": "thinking", "thinking": "hmm"},
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 10, "output_tokens": 5,
                      "cache_read_input_tokens": 100},
            "stop_sequence": null,
        });
        let out = anthropic_response_to_openai(&body).unwrap();
        // thinking block + cache field + stop_sequence key.
        assert_eq!(out.dropped_fields, 3);
        let v = out.value;
        assert_eq!(v["id"], "msg_1");
        assert_eq!(v["model"], "upstream-a");
        assert_eq!(v["object"], "chat.completion");
        assert_eq!(v["choices"][0]["message"]["content"], "two calls");
        assert_eq!(
            v["choices"][0]["message"]["tool_calls"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            v["choices"][0]["message"]["tool_calls"][1]["function"]["arguments"],
            r#"{"a":2}"#
        );
        assert_eq!(v["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(v["usage"]["prompt_tokens"], 10);
        assert_eq!(v["usage"]["completion_tokens"], 5);
        assert_eq!(v["usage"]["total_tokens"], 15);
    }

    #[test]
    fn test_openai_response_converts_content_calls_finish_and_usage() {
        let body = json!({
            "id": "chatcmpl_1",
            "object": "chat.completion",
            "created": 1,
            "model": "upstream-o",
            "choices": [
                {"index": 0,
                 "message": {"role": "assistant", "content": "done",
                             "tool_calls": [
                                 {"id": "call_1", "type": "function",
                                  "function": {"name": "add", "arguments": "{\"a\":1}"}},
                             ]},
                 "finish_reason": "tool_calls"},
                {"index": 1, "message": {"role": "assistant", "content": "lost"},
                 "finish_reason": "stop"},
            ],
            "usage": {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10},
        });
        let out = openai_response_to_anthropic(&body).unwrap();
        // Second choice + total_tokens are the only drops.
        assert_eq!(out.dropped_fields, 2);
        let v = out.value;
        assert_eq!(v["id"], "chatcmpl_1");
        assert_eq!(v["type"], "message");
        assert_eq!(v["role"], "assistant");
        assert_eq!(v["content"][0], json!({"type": "text", "text": "done"}));
        assert_eq!(v["content"][1]["type"], "tool_use");
        assert_eq!(v["content"][1]["input"], json!({"a": 1}));
        assert_eq!(v["stop_reason"], "tool_use");
        assert_eq!(v["usage"], json!({"input_tokens": 7, "output_tokens": 3}));
    }

    #[test]
    fn test_stop_reason_maps_cover_every_known_value() {
        for (openai, anthropic) in [
            ("stop", "end_turn"),
            ("length", "max_tokens"),
            ("tool_calls", "tool_use"),
            ("content_filter", "refusal"),
        ] {
            assert_eq!(anthropic_stop_reason(Some(openai)), anthropic, "{openai}");
        }
        assert_eq!(anthropic_stop_reason(Some("bogus")), "end_turn");
        assert_eq!(anthropic_stop_reason(None), "end_turn");

        for (anthropic, openai) in [
            ("end_turn", "stop"),
            ("max_tokens", "length"),
            ("tool_use", "tool_calls"),
            ("stop_sequence", "stop"),
            ("refusal", "stop"),
            ("model_context_window_exceeded", "length"),
        ] {
            assert_eq!(openai_finish_reason(Some(anthropic)), openai, "{anthropic}");
        }
        assert_eq!(openai_finish_reason(Some("bogus")), "stop");
        assert_eq!(openai_finish_reason(None), "stop");
    }

    #[test]
    fn test_same_format_translation_is_a_passthrough() {
        let body = json!({"model": "m", "custom": [1, 2]});
        for api in [ApiFormat::Openai, ApiFormat::Anthropic] {
            let request = translate_request(&body, api, api).unwrap();
            assert_eq!(request.value, body);
            assert_eq!(request.dropped_fields, 0);
            let response = translate_response(&body, api, api).unwrap();
            assert_eq!(response.value, body);
        }
    }

    #[test]
    fn test_parallel_flag_round_trips_inside_tool_choice() {
        // OpenAI -> Anthropic merges the flag into the mapped choice.
        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "tool_choice": "required",
            "parallel_tool_calls": false,
        });
        let out = openai_request_to_anthropic(&body).unwrap();
        assert_eq!(
            out.value["tool_choice"],
            json!({"type": "any", "disable_parallel_tool_use": true})
        );
        assert!(out.value.get("disable_parallel_tool_use").is_none());

        // Without an explicit choice the flag still nests under auto.
        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "parallel_tool_calls": false,
        });
        let out = openai_request_to_anthropic(&body).unwrap();
        assert_eq!(
            out.value["tool_choice"],
            json!({"type": "auto", "disable_parallel_tool_use": true})
        );

        // Anthropic -> OpenAI reads the flag from inside tool_choice.
        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 8,
            "tool_choice": {"type": "auto", "disable_parallel_tool_use": true},
        });
        let out = anthropic_request_to_openai(&body).unwrap();
        assert_eq!(out.value["tool_choice"], "auto");
        assert_eq!(out.value["parallel_tool_calls"], false);
    }

    #[test]
    fn test_anthropic_stream_requests_openai_usage() {
        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 8,
            "stream": true,
        });
        let out = anthropic_request_to_openai(&body).unwrap();
        assert_eq!(
            out.value["stream_options"],
            json!({"include_usage": true}),
            "translated streams must request the usage chunk the client expects"
        );

        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 8,
        });
        let out = anthropic_request_to_openai(&body).unwrap();
        assert!(out.value.get("stream_options").is_none());
    }

    #[test]
    fn test_contentless_upstream_responses_are_rejected() {
        let empty_message = json!({"id": "c", "choices": [{"message": {}}]});
        assert!(
            openai_response_to_anthropic(&empty_message).is_err(),
            "an OpenAI message with no content and no tool calls is malformed"
        );
        let null_content = json!({
            "id": "c",
            "choices": [{"message": {"role": "assistant", "content": Value::Null},
                "finish_reason": "stop"}],
        });
        assert!(
            openai_response_to_anthropic(&null_content).is_err(),
            "null content without tool calls is malformed"
        );
        let empty_content = json!({
            "id": "m", "model": "a", "content": [], "stop_reason": "end_turn",
        });
        assert!(
            anthropic_response_to_openai(&empty_content).is_err(),
            "an Anthropic response with no content blocks is malformed"
        );
    }

    #[test]
    fn test_nested_unknown_fields_are_counted() {
        let body = json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": "hi", "bogus": 1},
                {"role": "assistant", "content": "yo", "bogus": 2,
                 "tool_calls": [
                    {"id": "c", "type": "function", "bogus": 3,
                     "function": {"name": "f", "arguments": "{}"}},
                ]},
            ],
        });
        let out = openai_request_to_anthropic(&body).unwrap();
        assert_eq!(out.dropped_fields, 3);

        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi", "bogus": 1}],
            "max_tokens": 8,
        });
        let out = anthropic_request_to_openai(&body).unwrap();
        assert_eq!(out.dropped_fields, 1);

        let body = json!({
            "id": "c",
            "choices": [{"index": 0, "bogus": 1,
                "message": {"role": "assistant", "content": "hi", "bogus": 2},
                "finish_reason": "stop"}],
        });
        let out = openai_response_to_anthropic(&body).unwrap();
        assert_eq!(out.dropped_fields, 2);

        let body = json!({
            "id": "m", "model": "a",
            "content": [{"type": "text", "text": "hi", "bogus": 1}],
            "stop_reason": "end_turn",
        });
        let out = anthropic_response_to_openai(&body).unwrap();
        assert_eq!(out.dropped_fields, 1);
    }

    #[test]
    fn test_translation_errors_carry_no_request_content() {
        let sentinel = "sk-probe-SECRET-99";
        let openai = json!({
            "model": "m",
            "messages": [{"role": sentinel, "content": "hi"}],
        });
        let err = openai_request_to_anthropic(&openai).unwrap_err();
        assert_eq!(err.to_string(), "unsupported message role");
        assert!(!err.to_string().contains(sentinel));

        let anthropic = json!({
            "model": "m",
            "messages": [{"role": sentinel, "content": "hi"}],
        });
        let err = anthropic_request_to_openai(&anthropic).unwrap_err();
        assert_eq!(err.to_string(), "unsupported message role");
        assert!(!err.to_string().contains(sentinel));
    }
}
