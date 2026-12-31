//! OpenAI request translation.

use super::*;

/// Convert an OpenAI chat-completions request to an Anthropic messages
/// request. `body["model"]` is passed through (the caller rewrites it to
/// the upstream model first).
pub fn openai_request_to_anthropic(body: &Value) -> Result<Translated, TranslateError> {
    let obj = object(body)?;
    let mut counter = Counter::default();
    let mut out = serde_json::Map::new();

    let model = str_field(obj, "model").ok_or_else(|| TranslateError::new("missing model"))?;
    out.insert("model".into(), Value::String(model.to_string()));

    let messages = obj
        .get("messages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| TranslateError::new("missing messages"))?;
    let mut system_parts: Vec<String> = Vec::new();
    let mut converted: Vec<Value> = Vec::new();
    for message in messages {
        let msg = message
            .as_object()
            .ok_or_else(|| TranslateError::new("message must be an object"))?;
        let role = str_field(msg, "role").unwrap_or("");
        match role {
            "system" | "developer" => {
                count_unknown_keys(msg, &["role", "content"], &mut counter);
                if let Some(content) = msg.get("content") {
                    let text = openai_content_text(content, &mut counter);
                    if !text.is_empty() {
                        system_parts.push(text);
                    }
                }
            }
            "user" => {
                // name is dropped (counted here as unknown).
                count_unknown_keys(msg, &["role", "content"], &mut counter);
                converted.push(openai_user_to_anthropic(msg, &mut counter)?);
            }
            "assistant" => {
                // name and legacy function_call are dropped (counted here
                // as unknown); function_call cannot round-trip (no id).
                count_unknown_keys(msg, &["role", "content", "tool_calls"], &mut counter);
                converted.push(openai_assistant_to_anthropic(msg, &mut counter)?);
            }
            "tool" => {
                converted.push(openai_tool_to_anthropic(msg, &mut counter)?);
            }
            // Fixed diagnostic: the untrusted role value must not enter
            // logs or error responses.
            _ => {
                return Err(TranslateError::new("unsupported message role"));
            }
        }
    }
    if !system_parts.is_empty() {
        out.insert("system".into(), Value::String(system_parts.join("\n")));
    }
    out.insert("messages".into(), Value::Array(merge_same_role(converted)));

    if let Some(n) = u64_field(obj, "max_tokens") {
        out.insert("max_tokens".into(), Value::from(n));
    } else {
        if obj.contains_key("max_tokens") {
            counter.bump();
        }
        if let Some(n) = u64_field(obj, "max_completion_tokens") {
            out.insert("max_tokens".into(), Value::from(n));
        } else {
            if obj.contains_key("max_completion_tokens") {
                counter.bump();
            }
            out.insert(
                "max_tokens".into(),
                Value::from(DEFAULT_ANTHROPIC_MAX_TOKENS),
            );
        }
    }

    if let Some(stream) = obj.get("stream") {
        match stream.as_bool() {
            Some(flag) => {
                out.insert("stream".into(), Value::Bool(flag));
            }
            None => counter.bump(),
        }
    }
    if let Some(stop) = obj.get("stop") {
        match stop {
            Value::String(one) => {
                out.insert(
                    "stop_sequences".into(),
                    Value::Array(vec![Value::String(one.clone())]),
                );
            }
            Value::Array(stops) => {
                let mut kept = Vec::new();
                for stop in stops {
                    match stop.as_str() {
                        Some(text) => kept.push(Value::String(text.to_string())),
                        None => counter.bump(),
                    }
                }
                out.insert("stop_sequences".into(), Value::Array(kept));
            }
            _ => counter.bump(),
        }
    }
    for key in ["temperature", "top_p"] {
        if let Some(value) = obj.get(key) {
            if value.is_number() {
                out.insert(key.into(), value.clone());
            } else {
                counter.bump();
            }
        }
    }
    if let Some(tools) = obj.get("tools") {
        out.insert(
            "tools".into(),
            openai_tools_to_anthropic(tools, &mut counter)?,
        );
    }
    // Anthropic carries disable_parallel_tool_use inside tool_choice,
    // so the flag merges into the mapped choice object.
    let mut tool_choice = match obj.get("tool_choice") {
        None => None,
        Some(choice) => match openai_tool_choice_to_anthropic(choice, &mut counter) {
            Some(mapped) => Some(mapped),
            None => {
                counter.bump();
                None
            }
        },
    };
    if let Some(parallel) = obj.get("parallel_tool_calls") {
        match parallel.as_bool() {
            Some(false) => {
                let mut merged = tool_choice.unwrap_or_else(|| serde_json::json!({"type": "auto"}));
                if let Some(map) = merged.as_object_mut() {
                    map.insert("disable_parallel_tool_use".into(), Value::Bool(true));
                }
                tool_choice = Some(merged);
            }
            Some(true) => {}
            None => counter.bump(),
        }
    }
    if let Some(choice) = tool_choice {
        out.insert("tool_choice".into(), choice);
    }

    for (key, _) in obj.iter() {
        if !matches!(
            key.as_str(),
            "model"
                | "messages"
                | "max_tokens"
                | "max_completion_tokens"
                | "stream"
                | "stop"
                | "temperature"
                | "top_p"
                | "tools"
                | "tool_choice"
                | "parallel_tool_calls"
        ) {
            counter.bump();
        }
    }

    Ok(Translated {
        value: Value::Object(out),
        dropped_fields: counter.0,
    })
}

fn openai_user_to_anthropic(
    msg: &serde_json::Map<String, Value>,
    counter: &mut Counter,
) -> Result<Value, TranslateError> {
    let mut blocks: Vec<Value> = Vec::new();
    match msg.get("content") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) => {
            return Ok(serde_json::json!({"role": "user", "content": text}));
        }
        Some(Value::Array(parts)) => {
            for part in parts {
                let part_type = part.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if let Some(obj) = part.as_object() {
                    match part_type {
                        "text" => count_unknown_keys(obj, &["type", "text"], counter),
                        "image_url" => count_unknown_keys(obj, &["type", "image_url"], counter),
                        _ => {}
                    }
                }
                match part_type {
                    "text" => {
                        if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                            blocks.push(serde_json::json!({"type": "text", "text": text}));
                        } else {
                            counter.bump();
                        }
                    }
                    "image_url" => match openai_image_to_anthropic(part, counter) {
                        Some(block) => blocks.push(block),
                        None => counter.bump(),
                    },
                    _ => counter.bump(),
                }
            }
        }
        Some(_) => counter.bump(),
    }
    if blocks.len() == 1 && blocks[0].get("type").and_then(|t| t.as_str()) == Some("text") {
        let text = blocks[0].get("text").cloned().unwrap_or(Value::Null);
        return Ok(serde_json::json!({"role": "user", "content": text}));
    }
    Ok(serde_json::json!({"role": "user", "content": blocks}))
}

fn openai_image_to_anthropic(part: &Value, counter: &mut Counter) -> Option<Value> {
    if let Some(obj) = part.get("image_url").and_then(|u| u.as_object()) {
        // `detail` is recognized but never mapped onto the Anthropic
        // image: the dropped field still counts.
        count_unknown_keys(obj, &["url"], counter);
    }
    let url = part
        .get("image_url")
        .and_then(|u| u.as_str().or_else(|| u.get("url").and_then(|v| v.as_str())))?;
    if let Some(rest) = url.strip_prefix("data:") {
        let (media_type, data) = rest.split_once(";base64,")?;
        if media_type.is_empty() || data.is_empty() {
            return None;
        }
        return Some(serde_json::json!({
            "type": "image",
            "source": {"type": "base64", "media_type": media_type, "data": data},
        }));
    }
    Some(serde_json::json!({
        "type": "image",
        "source": {"type": "url", "url": url},
    }))
}

fn openai_assistant_to_anthropic(
    msg: &serde_json::Map<String, Value>,
    counter: &mut Counter,
) -> Result<Value, TranslateError> {
    // Note: name/function_call are counted by the caller's unknown-key
    // scan; legacy function_call cannot round-trip (no call id).
    let mut blocks: Vec<Value> = Vec::new();
    if let Some(content) = msg.get("content") {
        let text = openai_content_text(content, counter);
        if !text.is_empty() {
            blocks.push(serde_json::json!({"type": "text", "text": text}));
        }
    }
    if let Some(calls) = msg.get("tool_calls") {
        let calls = calls
            .as_array()
            .ok_or_else(|| TranslateError::new("tool_calls must be an array"))?;
        for call in calls {
            let call = call
                .as_object()
                .ok_or_else(|| TranslateError::new("tool call must be an object"))?;
            count_unknown_keys(call, &["id", "type", "function"], counter);
            if let Some(kind) = str_field(call, "type") {
                if kind != "function" {
                    counter.bump();
                    continue;
                }
            }
            let function = call
                .get("function")
                .and_then(|f| f.as_object())
                .ok_or_else(|| TranslateError::new("tool call misses function"))?;
            count_unknown_keys(function, &["name", "arguments"], counter);
            let name = str_field(function, "name")
                .ok_or_else(|| TranslateError::new("tool call misses a name"))?;
            let id = str_field(call, "id")
                .ok_or_else(|| TranslateError::new("tool call misses an id"))?;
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
                "id": id,
                "name": name,
                "input": input,
            }));
        }
    }
    if blocks.len() == 1 && blocks[0].get("type").and_then(|t| t.as_str()) == Some("text") {
        let text = blocks[0].get("text").cloned().unwrap_or(Value::Null);
        return Ok(serde_json::json!({"role": "assistant", "content": text}));
    }
    if blocks.is_empty() {
        return Ok(serde_json::json!({"role": "assistant", "content": ""}));
    }
    Ok(serde_json::json!({"role": "assistant", "content": blocks}))
}

fn openai_tool_to_anthropic(
    msg: &serde_json::Map<String, Value>,
    counter: &mut Counter,
) -> Result<Value, TranslateError> {
    count_unknown_keys(msg, &["role", "content", "tool_call_id"], counter);
    let id = str_field(msg, "tool_call_id")
        .ok_or_else(|| TranslateError::new("tool message misses tool_call_id"))?;
    let content = msg
        .get("content")
        .cloned()
        .unwrap_or(Value::String(String::new()));
    Ok(serde_json::json!({
        "role": "user",
        "content": [{"type": "tool_result", "tool_use_id": id, "content": content}],
    }))
}

/// Anthropic rejects two adjacent same-role messages; OpenAI tool results
/// map to `user` blocks, so adjacent pairs must be merged.
fn merge_same_role(messages: Vec<Value>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::with_capacity(messages.len());
    for message in messages {
        let role = message.get("role").and_then(|r| r.as_str()).unwrap_or("");
        let same = merged
            .last()
            .and_then(|m| m.get("role").and_then(|r| r.as_str()))
            == Some(role);
        if same && matches!(role, "user" | "assistant") {
            let content = message.get("content").cloned().unwrap_or(Value::Null);
            let last = merged.last_mut().expect("last exists");
            let mut blocks = last.get_mut("content").map(blocks_mut).unwrap_or_default();
            blocks.extend(content_blocks(content));
            if let Some(array) = last.get_mut("content") {
                *array = Value::Array(blocks);
            }
        } else {
            merged.push(message);
        }
    }
    merged
}

fn blocks_mut(content: &mut Value) -> Vec<Value> {
    match std::mem::replace(content, Value::Null) {
        Value::Array(blocks) => blocks,
        Value::String(text) => vec![serde_json::json!({"type": "text", "text": text})],
        _ => Vec::new(),
    }
}

fn content_blocks(content: Value) -> Vec<Value> {
    match content {
        Value::Array(blocks) => blocks,
        Value::String(text) => vec![serde_json::json!({"type": "text", "text": text})],
        _ => Vec::new(),
    }
}

fn openai_tools_to_anthropic(
    tools: &Value,
    counter: &mut Counter,
) -> Result<Value, TranslateError> {
    let tools = tools
        .as_array()
        .ok_or_else(|| TranslateError::new("tools must be an array"))?;
    let mut converted = Vec::with_capacity(tools.len());
    for tool in tools {
        let tool = tool
            .as_object()
            .ok_or_else(|| TranslateError::new("tool must be an object"))?;
        count_unknown_keys(tool, &["type", "function"], counter);
        if let Some(kind) = str_field(tool, "type") {
            if kind != "function" {
                counter.bump();
                continue;
            }
        }
        let function = tool
            .get("function")
            .and_then(|f| f.as_object())
            .ok_or_else(|| TranslateError::new("tool misses function"))?;
        // strict is dropped (counted here as unknown).
        count_unknown_keys(function, &["name", "description", "parameters"], counter);
        let name =
            str_field(function, "name").ok_or_else(|| TranslateError::new("tool misses a name"))?;
        let mut out = serde_json::json!({"name": name});
        if let Some(description) = str_field(function, "description") {
            out["description"] = Value::String(description.to_string());
        }
        match function.get("parameters") {
            None => {
                out["input_schema"] = serde_json::json!({"type": "object"});
            }
            Some(Value::Object(_)) => {
                out["input_schema"] = function["parameters"].clone();
            }
            Some(_) => {
                return Err(TranslateError::new("tool parameters must be an object"));
            }
        }
        converted.push(out);
    }
    Ok(Value::Array(converted))
}

fn openai_tool_choice_to_anthropic(choice: &Value, counter: &mut Counter) -> Option<Value> {
    match choice {
        Value::String(mode) => match mode.as_str() {
            "auto" => Some(serde_json::json!({"type": "auto"})),
            "none" => Some(serde_json::json!({"type": "none"})),
            "required" => Some(serde_json::json!({"type": "any"})),
            _ => None,
        },
        Value::Object(obj) => {
            count_unknown_keys(obj, &["type", "function"], counter);
            if str_field(obj, "type") != Some("function") {
                return None;
            }
            let function = obj.get("function").and_then(|f| f.as_object())?;
            count_unknown_keys(function, &["name"], counter);
            let name = str_field(function, "name")?;
            Some(serde_json::json!({"type": "tool", "name": name}))
        }
        _ => None,
    }
}
