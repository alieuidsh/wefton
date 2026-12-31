//! Non-streaming response translation.

use super::*;

/// Count unrecognized top-level fields of an Anthropic messages
/// response: the string-content shortcut and the block path must agree
///
fn count_anthropic_response_top_level(obj: &serde_json::Map<String, Value>, counter: &mut Counter) {
    for (key, _) in obj.iter() {
        if !matches!(
            key.as_str(),
            "id" | "model" | "content" | "stop_reason" | "usage" | "role" | "type"
        ) {
            counter.bump();
        }
    }
}

/// Convert an Anthropic messages response to an OpenAI chat-completion
/// response.
pub fn anthropic_response_to_openai(body: &Value) -> Result<Translated, TranslateError> {
    let obj = object(body)?;
    let mut counter = Counter::default();

    let id = str_field(obj, "id")
        .map(str::to_string)
        .unwrap_or_else(|| synthesized_id("chatcmpl"));
    let model = str_field(obj, "model").unwrap_or("").to_string();

    let content = obj
        .get("content")
        .ok_or_else(|| TranslateError::new("response misses content"))?;
    let blocks: Vec<&Value> = match content {
        Value::Array(blocks) => blocks.iter().collect(),
        Value::String(text) => {
            if text.is_empty() {
                return Err(TranslateError::new("upstream response has no content"));
            }
            // The string shortcut must count top-level unknown fields
            // exactly like the block path below.
            count_anthropic_response_top_level(obj, &mut counter);
            let text = text.clone();
            return Ok(Translated {
                value: openai_response_envelope(
                    &id,
                    &model,
                    Value::String(text),
                    Vec::new(),
                    openai_finish_reason(obj.get("stop_reason").and_then(|v| v.as_str())),
                    anthropic_usage_to_openai(obj.get("usage"), &mut counter),
                ),
                dropped_fields: counter.0,
            });
        }
        _ => return Err(TranslateError::new("response content must be an array")),
    };
    if blocks.is_empty() {
        return Err(TranslateError::new("upstream response has no content"));
    }
    let mut text = String::new();
    let mut calls: Vec<Value> = Vec::new();
    for block in blocks {
        let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if let Some(obj) = block.as_object() {
            match block_type {
                "text" => count_unknown_keys(obj, &["type", "text"], &mut counter),
                "tool_use" => {
                    count_unknown_keys(obj, &["type", "id", "name", "input"], &mut counter)
                }
                _ => {}
            }
        }
        match block_type {
            "text" => {
                if let Some(part) = block.get("text").and_then(|t| t.as_str()) {
                    text.push_str(part);
                } else {
                    counter.bump();
                }
            }
            "tool_use" => {
                let id = block
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| TranslateError::new("tool_use misses an id"))?;
                let name = block
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| TranslateError::new("tool_use misses a name"))?;
                let input = block.get("input").cloned().unwrap_or(Value::Null);
                let arguments = serde_json::to_string(&input)
                    .map_err(|_| TranslateError::new("tool_use input is not JSON"))?;
                calls.push(serde_json::json!({
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": arguments},
                }));
            }
            _ => counter.bump(),
        }
    }

    if text.is_empty() && calls.is_empty() {
        // Nonempty arrays with no usable block must not become blank
        // successes: the caller fails over instead.
        return Err(TranslateError::new(
            "upstream response has no usable content",
        ));
    }
    let content_value = if text.is_empty() && !calls.is_empty() {
        Value::Null
    } else {
        Value::String(text)
    };
    let usage = anthropic_usage_to_openai(obj.get("usage"), &mut counter);
    count_anthropic_response_top_level(obj, &mut counter);
    Ok(Translated {
        value: openai_response_envelope(
            &id,
            &model,
            content_value,
            calls,
            openai_finish_reason(obj.get("stop_reason").and_then(|v| v.as_str())),
            usage,
        ),
        dropped_fields: counter.0,
    })
}

fn anthropic_usage_to_openai(usage: Option<&Value>, counter: &mut Counter) -> Value {
    let mut prompt = 0u64;
    let mut completion = 0u64;
    if let Some(obj) = usage.and_then(|u| u.as_object()) {
        prompt = obj
            .get("input_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        completion = obj
            .get("output_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        for (key, _) in obj.iter() {
            if !matches!(key.as_str(), "input_tokens" | "output_tokens") {
                counter.bump();
            }
        }
    }
    serde_json::json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
    })
}

fn openai_response_envelope(
    id: &str,
    model: &str,
    content: Value,
    tool_calls: Vec<Value>,
    finish_reason: &str,
    usage: Value,
) -> Value {
    let mut message = serde_json::json!({"role": "assistant", "content": content});
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }
    serde_json::json!({
        "id": id,
        "object": "chat.completion",
        "created": now_secs(),
        "model": model,
        "choices": [{"index": 0, "message": message, "finish_reason": finish_reason}],
        "usage": usage,
    })
}

/// Convert an OpenAI chat-completion response to an Anthropic messages
/// response.
pub fn openai_response_to_anthropic(body: &Value) -> Result<Translated, TranslateError> {
    let obj = object(body)?;
    let mut counter = Counter::default();

    let id = str_field(obj, "id")
        .map(str::to_string)
        .unwrap_or_else(|| synthesized_id("msg"));
    let model = str_field(obj, "model").unwrap_or("").to_string();

    let choices = obj
        .get("choices")
        .and_then(|v| v.as_array())
        .filter(|c| !c.is_empty())
        .ok_or_else(|| TranslateError::new("response misses choices"))?;
    counter.dropped_add(choices.len().saturating_sub(1) as u64);
    let first = choices[0]
        .as_object()
        .ok_or_else(|| TranslateError::new("choice must be an object"))?;
    count_unknown_keys(first, &["index", "message", "finish_reason"], &mut counter);
    let message = first
        .get("message")
        .and_then(|m| m.as_object())
        .ok_or_else(|| TranslateError::new("choice misses message"))?;

    // A message with no content at all is malformed: converting it would
    // fabricate an empty success, so the caller fails over instead.
    let has_content = match message.get("content") {
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(parts)) => !parts.is_empty(),
        _ => false,
    };
    let has_calls = message
        .get("tool_calls")
        .and_then(|v| v.as_array())
        .is_some_and(|calls| !calls.is_empty());
    // An explicit refusal is content even with no ordinary text: without
    // this, a refusal is mistaken for a malformed message.
    let has_refusal = message
        .get("refusal")
        .and_then(|v| v.as_str())
        .is_some_and(|refusal| !refusal.is_empty());
    if !has_content && !has_calls && !has_refusal {
        return Err(TranslateError::new(
            "upstream response message has no content",
        ));
    }

    let mut blocks: Vec<Value> = Vec::new();
    match message.get("content") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) if !text.is_empty() => {
            blocks.push(serde_json::json!({"type": "text", "text": text}));
        }
        Some(Value::String(_)) => {}
        Some(Value::Array(parts)) => {
            for part in parts {
                let is_text = part.get("type").and_then(|t| t.as_str()) == Some("text");
                if is_text {
                    if let Some(obj) = part.as_object() {
                        count_unknown_keys(obj, &["type", "text"], &mut counter);
                    }
                }
                match part.get("text").and_then(|t| t.as_str()) {
                    Some(text) if is_text && !text.is_empty() => {
                        blocks.push(serde_json::json!({"type": "text", "text": text}));
                    }
                    _ => counter.bump(),
                }
            }
        }
        Some(_) => counter.bump(),
    }
    let mut stop_reason =
        anthropic_stop_reason(first.get("finish_reason").and_then(|v| v.as_str()));
    if let Some(Value::String(refusal)) = message.get("refusal") {
        if !refusal.is_empty() {
            blocks.push(serde_json::json!({"type": "text", "text": refusal}));
            stop_reason = "refusal";
        }
    }
    if let Some(calls) = message.get("tool_calls") {
        let calls = calls
            .as_array()
            .ok_or_else(|| TranslateError::new("tool_calls must be an array"))?;
        for call in calls {
            let call = call
                .as_object()
                .ok_or_else(|| TranslateError::new("tool call must be an object"))?;
            count_unknown_keys(call, &["id", "type", "function"], &mut counter);
            let function = call
                .get("function")
                .and_then(|f| f.as_object())
                .ok_or_else(|| TranslateError::new("tool call misses function"))?;
            count_unknown_keys(function, &["name", "arguments"], &mut counter);
            let tool_id = str_field(call, "id")
                .ok_or_else(|| TranslateError::new("tool call misses an id"))?;
            let name = str_field(function, "name")
                .ok_or_else(|| TranslateError::new("tool call misses a name"))?;
            let input = match function.get("arguments") {
                None => Value::Object(serde_json::Map::new()),
                Some(Value::String(text)) if text.is_empty() => {
                    Value::Object(serde_json::Map::new())
                }
                Some(Value::String(text)) => serde_json::from_str(text)
                    .map_err(|_| TranslateError::new("tool call arguments are not JSON"))?,
                Some(other) => other.clone(),
            };
            blocks.push(serde_json::json!({
                "type": "tool_use",
                "id": tool_id,
                "name": name,
                "input": input,
            }));
        }
    }
    if blocks.is_empty() {
        // No text, refusal or call survived the content: converting would
        // fabricate an empty success, so the caller fails over instead.
        return Err(TranslateError::new(
            "upstream response message has no usable content",
        ));
    }
    // function_call is dropped (counted here as unknown).
    count_unknown_keys(
        message,
        &["role", "content", "tool_calls", "refusal"],
        &mut counter,
    );

    let usage = openai_usage_to_anthropic(obj.get("usage"), &mut counter);
    for (key, _) in obj.iter() {
        if !matches!(
            key.as_str(),
            "id" | "model" | "choices" | "usage" | "object" | "created" | "system_fingerprint"
        ) {
            counter.bump();
        }
    }
    Ok(Translated {
        value: serde_json::json!({
            "id": id,
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": blocks,
            "stop_reason": stop_reason,
            "usage": usage,
        }),
        dropped_fields: counter.0,
    })
}

fn openai_usage_to_anthropic(usage: Option<&Value>, counter: &mut Counter) -> Value {
    let mut input = 0u64;
    let mut output = 0u64;
    if let Some(obj) = usage.and_then(|u| u.as_object()) {
        input = obj
            .get("prompt_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        output = obj
            .get("completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        for (key, _) in obj.iter() {
            if !matches!(key.as_str(), "prompt_tokens" | "completion_tokens") {
                counter.bump();
            }
        }
    }
    serde_json::json!({"input_tokens": input, "output_tokens": output})
}
