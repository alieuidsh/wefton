#[test]
fn openai_request_is_served_by_an_anthropic_upstream() {
    let mut upstream =
        CannedUpstream::start(json_responder(200, anthropic_text_reply("up-a", "你好")));
    let config = gateway_config(
        &[provider("claude", upstream.addr, "anthropic", "up-a")],
        &[("claude", "up-a")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [
            {"role": "system", "content": "answer in Traditional Chinese"},
            {"role": "user", "content": "greet me", "bogus_field": 1},
        ],
        "max_tokens": 32,
        "temperature": 0.2,
    });
    let (status, headers, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);

    // The Anthropic upstream saw an Anthropic-shaped request at /v1/messages.
    let seen = upstream.requests();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/messages");
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(sent["model"], "up-a");
    assert_eq!(sent["system"], "answer in Traditional Chinese");
    assert_eq!(sent["messages"][0]["role"], "user");
    assert_eq!(sent["max_tokens"], 32);
    assert_eq!(sent["temperature"], 0.2);
    assert_eq!(
        header(&seen[0].headers, "x-api-key"),
        Some("canned-key"),
        "Anthropic upstreams authenticate with x-api-key"
    );

    // The OpenAI client got an OpenAI-shaped reply with converted usage.
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["object"], "chat.completion");
    assert_eq!(reply["choices"][0]["message"]["content"], "你好");
    assert_eq!(reply["choices"][0]["finish_reason"], "stop");
    assert_eq!(reply["usage"]["prompt_tokens"], 11);
    assert_eq!(reply["usage"]["completion_tokens"], 3);
    assert_eq!(
        header(&headers, "x-wefton-dropped-fields"),
        Some("1"),
        "the one unknown nested request field is counted end to end"
    );

    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn anthropic_request_is_served_by_an_openai_upstream() {
    let mut upstream =
        CannedUpstream::start(json_responder(200, openai_text_reply("up-o", "hello")));
    let config = gateway_config(
        &[provider("groq", upstream.addr, "openai", "up-o")],
        &[("groq", "up-o")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "system": "be brief",
        "messages": [{"role": "user", "content": "greet me"}],
        "max_tokens": 32,
    });
    let (status, headers, body) = post_gateway(
        addr,
        "/v1/messages",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);

    let seen = upstream.requests();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/chat/completions");
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(sent["model"], "up-o");
    assert_eq!(
        sent["messages"][0],
        serde_json::json!({"role": "system", "content": "be brief"})
    );
    assert_eq!(sent["messages"][1]["content"], "greet me");
    assert_eq!(sent["max_tokens"], 32);
    assert!(
        header(&seen[0].headers, "authorization")
            .unwrap_or_default()
            .starts_with("Bearer "),
        "OpenAI upstreams authenticate with a Bearer token"
    );

    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["type"], "message");
    assert_eq!(reply["content"][0]["text"], "hello");
    assert_eq!(reply["stop_reason"], "end_turn");
    assert_eq!(reply["usage"]["input_tokens"], 12);
    assert_eq!(reply["usage"]["output_tokens"], 4);
    assert!(
        header(&headers, "x-wefton-dropped-fields").is_some(),
        "translated replies report the dropped-field count"
    );

    gateway.stop().unwrap();
    upstream.stop();
}

fn anthropic_sse_fixture() -> Vec<u8> {
    [
        "event: message_start",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_stream\",\"model\":\"up-a\",\"usage\":{\"input_tokens\":9,\"output_tokens\":0}}}",
        "",
        "event: content_block_start",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}",
        "",
        "event: content_block_delta",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel\"}}",
        "",
        "event: content_block_delta",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}",
        "",
        "event: content_block_start",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_s\",\"name\":\"get_weather\"}}",
        "",
        "event: content_block_delta",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"city\\\":\"}}",
        "",
        "event: content_block_delta",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"Taipei\\\"}\"}}",
        "",
        "event: message_delta",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}",
        "",
        "event: message_stop",
        "data: {\"type\":\"message_stop\"}",
        "",
    ]
    .join("\n")
    .into_bytes()
}

fn openai_sse_fixture() -> Vec<u8> {
    [
        "data: {\"id\":\"chatcmpl_stream\",\"model\":\"up-o\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"}}]}",
        "",
        "data: {\"id\":\"chatcmpl_stream\",\"model\":\"up-o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hel\"}}]}",
        "",
        "data: {\"id\":\"chatcmpl_stream\",\"model\":\"up-o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"}}]}",
        "",
        "data: {\"id\":\"chatcmpl_stream\",\"model\":\"up-o\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_t\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\":\"}}]}}]}",
        "",
        "data: {\"id\":\"chatcmpl_stream\",\"model\":\"up-o\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Taipei\\\"}\"}}]}}]}",
        "",
        "data: {\"id\":\"chatcmpl_stream\",\"model\":\"up-o\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":7}}",
        "",
        "data: [DONE]",
        "",
    ]
    .join("\n")
    .into_bytes()
}

#[test]
fn openai_stream_is_served_by_an_anthropic_upstream() {
    let sse = anthropic_sse_fixture();
    let mut upstream = CannedUpstream::start(Arc::new(move |_, _| {
        (200, sse.clone(), "text/event-stream")
    }));
    let config = gateway_config(
        &[provider("claude", upstream.addr, "anthropic", "up-a")],
        &[("claude", "up-a")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "stream me"}],
        "max_tokens": 32,
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    let (status, headers, body) = post_gateway_stream(
        addr,
        "/v1/chat/completions",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    assert!(
        header(&headers, "x-wefton-dropped-fields").is_some(),
        "translated streams report the request dropped-field count"
    );

    let seen = upstream.requests();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/messages");
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(sent["stream"], true);

    let frames = sse_frames(&body);
    assert_eq!(frames[0]["choices"][0]["delta"]["role"], "assistant");
    let text: String = frames
        .iter()
        .filter_map(|f| {
            f.get("choices")?
                .get(0)?
                .get("delta")?
                .get("content")?
                .as_str()
        })
        .collect();
    assert_eq!(text, "Hello");
    let mut tool_id = String::new();
    let mut tool_name = String::new();
    let mut arguments = String::new();
    for frame in &frames {
        if let Some(call) = frame
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("delta"))
            .and_then(|d| d.get("tool_calls"))
            .and_then(|t| t.get(0))
        {
            if let Some(id) = call.get("id").and_then(|v| v.as_str()) {
                tool_id = id.to_string();
            }
            if let Some(name) = call
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|v| v.as_str())
            {
                tool_name = name.to_string();
            }
            if let Some(fragment) = call
                .get("function")
                .and_then(|f| f.get("arguments"))
                .and_then(|v| v.as_str())
            {
                arguments.push_str(fragment);
            }
        }
    }
    assert_eq!(tool_id, "call_s");
    assert_eq!(tool_name, "get_weather");
    assert_eq!(arguments, "{\"city\":\"Taipei\"}");
    let finish = frames.len() - 3;
    assert_eq!(frames[finish]["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(frames[finish + 1]["usage"]["prompt_tokens"], 9);
    assert_eq!(frames[finish + 1]["usage"]["completion_tokens"], 5);
    assert_eq!(
        frames[finish + 2],
        serde_json::Value::String("[DONE]".into())
    );

    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn anthropic_stream_is_served_by_an_openai_upstream() {
    let sse = openai_sse_fixture();
    let mut upstream = CannedUpstream::start(Arc::new(move |_, _| {
        (200, sse.clone(), "text/event-stream")
    }));
    let config = gateway_config(
        &[provider("groq", upstream.addr, "openai", "up-o")],
        &[("groq", "up-o")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "stream me"}],
        "max_tokens": 32,
        "stream": true,
    });
    let (status, _, body) = post_gateway_stream(
        addr,
        "/v1/messages",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 200);

    let seen = upstream.requests();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/chat/completions");
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(sent["stream"], true);
    assert_eq!(sent["stream_options"]["include_usage"], true);

    let frames = sse_frames(&body);
    assert_eq!(frames[0]["type"], "message_start");
    assert_eq!(frames[0]["message"]["id"], "chatcmpl_stream");
    let text: String = frames
        .iter()
        .filter(|f| {
            f.get("delta")
                .and_then(|d| d.get("type"))
                .and_then(|t| t.as_str())
                == Some("text_delta")
        })
        .filter_map(|f| f.get("delta")?.get("text")?.as_str())
        .collect();
    assert_eq!(text, "Hello");
    let tool_start = frames
        .iter()
        .find(|f| {
            f.get("content_block")
                .and_then(|b| b.get("type"))
                .and_then(|t| t.as_str())
                == Some("tool_use")
        })
        .expect("tool_use block start");
    assert_eq!(tool_start["content_block"]["id"], "call_t");
    assert_eq!(tool_start["content_block"]["name"], "get_weather");
    let arguments: String = frames
        .iter()
        .filter_map(|f| f.get("delta")?.get("partial_json")?.as_str())
        .collect();
    assert_eq!(arguments, "{\"city\":\"Taipei\"}");
    // Text block 0 and tool block 1 each get a stop first.
    let stops: Vec<&serde_json::Value> = frames
        .iter()
        .filter(|f| f.get("type").and_then(|t| t.as_str()) == Some("content_block_stop"))
        .collect();
    assert_eq!(stops.len(), 2);
    assert_eq!(stops[0]["index"], 0);
    assert_eq!(stops[1]["index"], 1);
    let stop = frames.len() - 2;
    assert_eq!(frames[stop]["type"], "message_delta");
    assert_eq!(frames[stop]["delta"]["stop_reason"], "tool_use");
    assert_eq!(frames[stop]["usage"]["input_tokens"], 10);
    assert_eq!(frames[stop]["usage"]["output_tokens"], 7);
    assert_eq!(frames[stop + 1]["type"], "message_stop");

    gateway.stop().unwrap();
    upstream.stop();
}

fn weather_tool_openai() -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": "get_weather",
            "description": "current weather for a city",
            "parameters": {"type": "object",
                "properties": {"city": {"type": "string"}}},
        },
    })
}

#[test]
fn openai_tool_round_trip_runs_through_an_anthropic_upstream() {
    let first = anthropic_tool_reply();
    let second = anthropic_text_reply("up-a", "It is 25°C in Taipei");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_handler = calls.clone();
    let responder: Responder = Arc::new(move |_, _| {
        let n = calls_handler.fetch_add(1, Ordering::SeqCst);
        let body = if n == 0 { &first } else { &second };
        (200, body.to_string().into_bytes(), "application/json")
    });
    let mut upstream = CannedUpstream::start(responder);
    let config = gateway_config(
        &[provider("claude", upstream.addr, "anthropic", "up-a")],
        &[("claude", "up-a")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);
    let token = gateway.token().to_string();

    // Turn 1: the user asks; the tool call comes back in OpenAI shape.
    let turn1 = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "weather in Taipei?"}],
        "max_tokens": 64,
        "tools": [weather_tool_openai()],
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        &token,
        &turn1.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        reply["choices"][0]["message"]["tool_calls"][0]["id"],
        "call_9"
    );
    assert_eq!(
        reply["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "get_weather"
    );
    assert_eq!(
        reply["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
        "{\"city\":\"Taipei\"}"
    );

    let seen = upstream.requests();
    assert_eq!(seen.len(), 1);
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(sent["tools"][0]["name"], "get_weather");
    assert_eq!(sent["tools"][0]["input_schema"]["type"], "object");

    // Turn 2: the tool result goes out and the final text comes back.
    let turn2 = serde_json::json!({
        "model": "route",
        "messages": [
            {"role": "user", "content": "weather in Taipei?"},
            {"role": "assistant", "content": serde_json::Value::Null,
             "tool_calls": reply["choices"][0]["message"]["tool_calls"].clone()},
            {"role": "tool", "tool_call_id": "call_9", "content": "25°C and humid"},
        ],
        "max_tokens": 64,
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        &token,
        &turn2.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        reply["choices"][0]["message"]["content"],
        "It is 25°C in Taipei"
    );

    let seen = upstream.requests();
    assert_eq!(seen.len(), 2);
    let sent: serde_json::Value = serde_json::from_slice(&seen[1].body).unwrap();
    assert_eq!(sent["messages"][1]["content"][0]["type"], "tool_use");
    assert_eq!(sent["messages"][1]["content"][0]["id"], "call_9");
    assert_eq!(sent["messages"][2]["content"][0]["type"], "tool_result");
    assert_eq!(
        sent["messages"][2]["content"][0]["content"],
        "25°C and humid"
    );

    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn anthropic_tool_round_trip_runs_through_an_openai_upstream() {
    let first = openai_tool_reply();
    let second = openai_text_reply("up-o", "It is 25°C in Taipei");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_handler = calls.clone();
    let responder: Responder = Arc::new(move |_, _| {
        let n = calls_handler.fetch_add(1, Ordering::SeqCst);
        let body = if n == 0 { &first } else { &second };
        (200, body.to_string().into_bytes(), "application/json")
    });
    let mut upstream = CannedUpstream::start(responder);
    let config = gateway_config(
        &[provider("groq", upstream.addr, "openai", "up-o")],
        &[("groq", "up-o")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);
    let token = gateway.token().to_string();

    let turn1 = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "weather in Taipei?"}],
        "max_tokens": 64,
        "tools": [{"name": "get_weather",
            "description": "current weather for a city",
            "input_schema": {"type": "object"}}],
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/messages",
        &token,
        &turn1.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["stop_reason"], "tool_use");
    assert_eq!(reply["content"][0]["id"], "call_7");
    assert_eq!(
        reply["content"][0]["input"],
        serde_json::json!({"city": "Taipei"})
    );

    let seen = upstream.requests();
    assert_eq!(seen.len(), 1);
    let sent: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(sent["tools"][0]["function"]["name"], "get_weather");
    assert_eq!(sent["tools"][0]["function"]["parameters"]["type"], "object");

    let turn2 = serde_json::json!({
        "model": "route",
        "messages": [
            {"role": "user", "content": "weather in Taipei?"},
            {"role": "assistant", "content": reply["content"].clone()},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "call_7",
                 "content": "25°C and humid"},
            ]},
        ],
        "max_tokens": 64,
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/messages",
        &token,
        &turn2.to_string().into_bytes(),
    );
    assert_eq!(status, 200);
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["content"][0]["text"], "It is 25°C in Taipei");

    let seen = upstream.requests();
    assert_eq!(seen.len(), 2);
    let sent: serde_json::Value = serde_json::from_slice(&seen[1].body).unwrap();
    assert_eq!(sent["messages"][1]["tool_calls"][0]["id"], "call_7");
    assert_eq!(sent["messages"][2]["role"], "tool");
    assert_eq!(sent["messages"][2]["tool_call_id"], "call_7");
    assert_eq!(sent["messages"][2]["content"], "25°C and humid");

    gateway.stop().unwrap();
    upstream.stop();
}

#[test]
fn anthropic_client_sees_a_translated_upstream_client_error() {
    // A 400 from the upstream passes through (Anthropic client semantics)
    // but only as our own fault in the client's error envelope: no word of
    // the provider's message goes on.
    let failure = serde_json::json!({"error": {"message": "bad max_tokens", "type": "invalid_request_error"}});
    let mut upstream = CannedUpstream::start(json_responder(400, failure));
    let config = gateway_config(
        &[provider("groq", upstream.addr, "openai", "up-o")],
        &[("groq", "up-o")],
        "",
    );
    let (_host, mut gateway) = launch(config);
    let addr = gateway_addr(&gateway);

    let request = serde_json::json!({
        "model": "route",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 16,
    });
    let (status, _, body) = post_gateway(
        addr,
        "/v1/messages",
        gateway.token(),
        &request.to_string().into_bytes(),
    );
    assert_eq!(status, 400);
    assert_eq!(upstream.count(), 1);
    let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["type"], "error");
    assert_eq!(reply["error"]["type"], "invalid_request_error");
    assert_eq!(
        reply["error"]["message"],
        "the provider refused the request: change the request and ask again"
    );
    assert!(
        !body.windows(12).any(|w| w == b"bad max_tokens"),
        "the provider's words went on"
    );

    gateway.stop().unwrap();
    upstream.stop();
}
