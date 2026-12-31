//! Anthropic request translation.

use super::*;

/// Convert an Anthropic messages request to an OpenAI chat-completions
/// request. `body["model"]` is passed through (the caller rewrites it to
/// the upstream model first).
pub fn anthropic_request_to_openai(body: &Value) -> Result<Translated, TranslateError> {
    let obj = object(body)?;
    let mut counter = Counter::default();
    let mut out = serde_json::Map::new();

    let model = str_field(obj, "model").ok_or_else(|| TranslateError::new("missing model"))?;
    out.insert("model".into(), Value::String(model.to_string()));

    let mut messages: Vec<Value> = Vec::new();
    if let Some(system) = obj.get("system") {
        let mut texts: Vec<String> = Vec::new();
        match system {
            Value::String(text) => texts.push(text.clone()),
            Value::Array(blocks) => {
                for block in blocks {
                    let is_text = block.get("type").and_then(|t| t.as_str()) == Some("text");
                    if is_text {
                        if let Some(obj) = block.as_object() {
                            count_unknown_keys(obj, &["type", "text"], &mut counter);
                        }
                    }
                    match block.get("text").and_then(|t| t.as_str()) {
                        Some(text) if is_text => texts.push(text.to_string()),
                        _ => counter.bump(),
                    }
                }
            }
            _ => counter.bump(),
        }
        if !texts.is_empty() {
            messages.push(serde_json::json!({"role": "system", "content": texts.join("\n")}));
        }
    }

    let source = obj
        .get("messages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| TranslateError::new("missing messages"))?;
    for message in source {
        let msg = message
            .as_object()
            .ok_or_else(|| TranslateError::new("message must be an object"))?;
        match str_field(msg, "role").unwrap_or("") {
            "user" => {
                count_unknown_keys(msg, &["role", "content"], &mut counter);
                anthropic_user_to_openai(msg, &mut counter, &mut messages)?;
            }
            "assistant" => {
                count_unknown_keys(msg, &["role", "content"], &mut counter);
                messages.push(anthropic_assistant_to_openai(msg, &mut counter)?);
            }
            // Fixed diagnostic: the untrusted role value must not enter
            // logs or error responses.
            _ => {
                return Err(TranslateError::new("unsupported message role"));
            }
        }
    }
    out.insert("messages".into(), Value::Array(messages));

    if let Some(max_tokens) = obj.get("max_tokens") {
        match max_tokens.as_u64() {
            Some(n) => {
                out.insert("max_tokens".into(), Value::from(n));
            }
            None => counter.bump(),
        }
    }
    if let Some(stop) = obj.get("stop_sequences") {
        match stop.as_array() {
            Some(stops) => {
                out.insert("stop".into(), Value::Array(stops.clone()));
            }
            None => counter.bump(),
        }
    }
    if let Some(stream) = obj.get("stream") {
        match stream.as_bool() {
            Some(flag) => {
                out.insert("stream".into(), Value::Bool(flag));
                if flag {
                    // OpenAI streams omit usage unless asked; the
                    // Anthropic client always expects message_delta
                    // usage, so translated streams request it.
                    out.insert(
                        "stream_options".into(),
                        serde_json::json!({"include_usage": true}),
                    );
                }
            }
            None => counter.bump(),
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
    if obj.contains_key("top_k") {
        counter.bump();
    }
    if let Some(tools) = obj.get("tools") {
        out.insert(
            "tools".into(),
            anthropic_tools_to_openai(tools, &mut counter)?,
        );
    }
    if let Some(choice) = obj.get("tool_choice") {
        match anthropic_tool_choice_to_openai(choice, &mut counter) {
            Some(mapped) => {
                out.insert("tool_choice".into(), mapped);
            }
            None => counter.bump(),
        }
        // Anthropic carries the flag inside tool_choice.
        if choice
            .get("disable_parallel_tool_use")
            .and_then(|v| v.as_bool())
            == Some(true)
        {
            out.insert("parallel_tool_calls".into(), Value::Bool(false));
        }
    }

    for (key, _) in obj.iter() {
        if !matches!(
            key.as_str(),
            "model"
                | "system"
                | "messages"
                | "max_tokens"
                | "stream"
                | "stop_sequences"
                | "temperature"
                | "top_p"
                | "top_k"
                | "tools"
                | "tool_choice"
        ) {
            counter.bump();
        }
    }

    Ok(Translated {
        value: Value::Object(out),
        dropped_fields: counter.0,
    })
}

fn anthropic_user_to_openai(
    msg: &serde_json::Map<String, Value>,
    counter: &mut Counter,
    messages: &mut Vec<Value>,
) -> Result<(), TranslateError> {
    let mut parts: Vec<Value> = Vec::new();
    let mut tools: Vec<Value> = Vec::new();
    match msg.get("content") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) => {
            messages.push(serde_json::json!({"role": "user", "content": text}));
            return Ok(());
        }
        Some(Value::Array(blocks)) => {
            for block in blocks {
                let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if let Some(obj) = block.as_object() {
                    match block_type {
                        "text" => count_unknown_keys(obj, &["type", "text"], counter),
                        "image" => count_unknown_keys(obj, &["type", "source"], counter),
                        "tool_result" => {
                            count_unknown_keys(obj, &["type", "tool_use_id", "content"], counter)
                        }
                        _ => {}
                    }
                }
                match block_type {
                    "text" => {
                        if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                            parts.push(serde_json::json!({"type": "text", "text": text}));
                        } else {
                            counter.bump();
                        }
                    }
                    "image" => match anthropic_image_to_openai(block, counter) {
                        Some(part) => parts.push(part),
                        None => counter.bump(),
                    },
                    "tool_result" => {
                        tools.push(anthropic_tool_result_to_openai(block, counter)?);
                    }
                    _ => counter.bump(),
                }
            }
        }
        Some(_) => counter.bump(),
    }
    // Tool results go out before the accompanying user text, so they
    // directly follow their assistant call as OpenAI upstreams require.
    let user_text =
        if parts.len() == 1 && parts[0].get("type").and_then(|t| t.as_str()) == Some("text") {
            let text = parts[0].get("text").cloned().unwrap_or(Value::Null);
            Some(serde_json::json!({"role": "user", "content": text}))
        } else if !parts.is_empty() {
            Some(serde_json::json!({"role": "user", "content": parts}))
        } else if tools.is_empty() {
            Some(serde_json::json!({"role": "user", "content": ""}))
        } else {
            None
        };
    messages.extend(tools);
    messages.extend(user_text);
    Ok(())
}

fn anthropic_image_to_openai(block: &Value, counter: &mut Counter) -> Option<Value> {
    if let Some(obj) = block.get("source").and_then(|s| s.as_object()) {
        count_unknown_keys(obj, &["type", "url", "media_type", "data"], counter);
    }
    let source = block.get("source")?;
    match source.get("type").and_then(|t| t.as_str()) {
        Some("url") => {
            let url = source.get("url").and_then(|u| u.as_str())?;
            Some(serde_json::json!({"type": "image_url", "image_url": {"url": url}}))
        }
        Some("base64") => {
            let media_type = source.get("media_type").and_then(|m| m.as_str())?;
            let data = source.get("data").and_then(|d| d.as_str())?;
            Some(serde_json::json!({
                "type": "image_url",
                "image_url": {"url": format!("data:{media_type};base64,{data}")},
            }))
        }
        _ => None,
    }
}

fn anthropic_tool_result_to_openai(
    block: &Value,
    counter: &mut Counter,
) -> Result<Value, TranslateError> {
    let id = block
        .get("tool_use_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| TranslateError::new("tool_result misses tool_use_id"))?;
    // Note: is_error is counted by the caller's unknown-key scan;
    // OpenAI tool messages have no error marker.
    let content = match block.get("content") {
        None | Some(Value::Null) => Value::String(String::new()),
        Some(Value::String(text)) => Value::String(text.clone()),
        Some(Value::Array(blocks)) => {
            let mut parts = Vec::new();
            for block in blocks {
                if let Some(obj) = block.as_object() {
                    count_unknown_keys(obj, &["type", "text"], counter);
                }
                let is_text = block.get("type").and_then(|t| t.as_str()) == Some("text");
                match block.get("text").and_then(|t| t.as_str()) {
                    Some(text) if is_text => {
                        parts.push(serde_json::json!({"type": "text", "text": text}));
                    }
                    _ => counter.bump(),
                }
            }
            Value::Array(parts)
        }
        Some(other) => other.clone(),
    };
    Ok(serde_json::json!({"role": "tool", "tool_call_id": id, "content": content}))
}

fn anthropic_assistant_to_openai(
    msg: &serde_json::Map<String, Value>,
    counter: &mut Counter,
) -> Result<Value, TranslateError> {
    let mut text = String::new();
    let mut calls: Vec<Value> = Vec::new();
    let blocks: Vec<&Value> = match msg.get("content") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(one)) => {
            text.push_str(one);
            Vec::new()
        }
        Some(Value::Array(blocks)) => blocks.iter().collect(),
        Some(_) => {
            counter.bump();
            Vec::new()
        }
    };
    for block in blocks {
        let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if let Some(obj) = block.as_object() {
            match block_type {
                "text" => count_unknown_keys(obj, &["type", "text"], counter),
                "tool_use" => count_unknown_keys(obj, &["type", "id", "name", "input"], counter),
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
    let mut out = serde_json::json!({"role": "assistant"});
    if text.is_empty() && !calls.is_empty() {
        out["content"] = Value::Null;
    } else {
        out["content"] = Value::String(text);
    }
    if !calls.is_empty() {
        out["tool_calls"] = Value::Array(calls);
    }
    Ok(out)
}

fn anthropic_tools_to_openai(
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
        count_unknown_keys(
            tool,
            &["name", "description", "input_schema", "type"],
            counter,
        );
        let name =
            str_field(tool, "name").ok_or_else(|| TranslateError::new("tool misses a name"))?;
        if tool
            .get("type")
            .and_then(|t| t.as_str())
            .is_some_and(|t| t != "custom")
        {
            // Server-side tools (web search, computer use) have no OpenAI
            // equivalent in a chat request; they are dropped, never faked.
            counter.bump();
            continue;
        }
        let mut function = serde_json::json!({"name": name});
        if let Some(description) = str_field(tool, "description") {
            function["description"] = Value::String(description.to_string());
        }
        match tool.get("input_schema") {
            None => {
                function["parameters"] = serde_json::json!({"type": "object"});
            }
            Some(Value::Object(_)) => {
                function["parameters"] = tool["input_schema"].clone();
            }
            Some(_) => {
                return Err(TranslateError::new("tool input_schema must be an object"));
            }
        }
        converted.push(serde_json::json!({"type": "function", "function": function}));
    }
    Ok(Value::Array(converted))
}

fn anthropic_tool_choice_to_openai(choice: &Value, counter: &mut Counter) -> Option<Value> {
    let obj = choice.as_object()?;
    count_unknown_keys(obj, &["type", "name", "disable_parallel_tool_use"], counter);
    match str_field(obj, "type") {
        Some("auto") => Some(Value::String("auto".into())),
        Some("any") => Some(Value::String("required".into())),
        Some("none") => Some(Value::String("none".into())),
        Some("tool") => {
            let name = str_field(obj, "name")?;
            Some(serde_json::json!({"type": "function", "function": {"name": name}}))
        }
        _ => None,
    }
}
