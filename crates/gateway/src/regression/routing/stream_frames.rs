use super::*;

/// A well-formed frame of an unknown type without any error is
/// dropped and counted while the stream goes on; provider comments never
/// go on — the only keep-alive is ours.
#[tokio::test]
async fn route_r8_unknown_frames_drop_and_comments_are_ours() {
    let wire = "data: {\"choices\":[{\"delta\":{\"content\":\"before\"}}]}\n\n\
        data: {\"type\":\"future_event\",\"note\":\"brand new\"}\n\n\
        : zirconium keepalive note\n\n\
        data: {\"choices\":[{\"delta\":{\"content\":\"after\"}}]}\n\n\
        data: [DONE]\n\n";
    let stub = Stub::fixed(wire).await;
    let server = Server::new(config(&[&stub])).await;
    let text = drain(server.post("chat/completions", true)).await;
    assert!(!text.contains("future_event"), "{text:?}");
    assert!(!text.contains("zirconium"), "{text:?}");
    assert!(text.contains("before"), "{text:?}");
    assert!(text.contains("after"), "{text:?}");
    assert!(text.contains("[DONE]"), "{text:?}");
    // Our own keep-alive stands where the provider's comment was.
    assert!(text.contains(":\n\n"), "{text:?}");
}

/// 50 ordinary streams of every API through the real relay, byte
/// for byte.
#[tokio::test]
async fn route_r8_ordinary_streams_pass_byte_for_byte() {
    for api in ["chat", "messages", "responses"] {
        let bodies: Vec<String> = (0..50).map(|n| r8_ordinary_stream(api, n)).collect();
        let owned = bodies.clone();
        let stub = Stub::serve(move |call| {
            let body = owned[call - 1].clone();
            async move { body.into_response() }
        })
        .await;
        let mut cfg = config(&[&stub]);
        if api == "messages" {
            cfg.providers[0].api = config::ApiFormat::Anthropic;
        }
        let server = Server::new(cfg).await;
        for (n, wanted) in bodies.iter().enumerate() {
            let text = match api {
                "chat" => drain(server.post("chat/completions", true)).await,
                "messages" => server
                    .req(Method::POST, "messages")
                    .json(&json!({"model":"route","max_tokens":99,
                            "messages":[{"role":"user","content":"hi"}],"stream":true}))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
                _ => server
                    .req(Method::POST, "responses")
                    .json(&json!({"model":"route","input":"hi","stream":true}))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
            };
            assert_eq!(text, *wanted, "{api} stream {n}");
        }
        assert_eq!(stub.calls().len(), 50, "{api}: one call a stream");
    }
}

/// One ordinary stream of an API, varied by `n`: answer frames only, no
/// comments and no marked words, so it must pass byte for byte.
fn r8_ordinary_stream(api: &str, n: usize) -> String {
    match api {
        "chat" => {
            let mut wire = format!(
                "data: {{\"id\":\"c{n}\",\"model\":\"m\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\"}}}}]}}\n\n"
            );
            for part in 0..=n % 3 {
                wire.push_str(&format!(
                    "data: {{\"id\":\"c{n}\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"hello {n}-{part}\"}}}}]}}\n\n"
                ));
            }
            if n.is_multiple_of(2) {
                wire.push_str(&format!(
                    "data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{n},\"completion_tokens\":1}}}}\n\n"
                ));
            }
            wire.push_str("data: [DONE]\n\n");
            wire
        }
        "responses" => {
            let mut wire = format!(
                "data: {{\"type\":\"response.created\",\"sequence_number\":0,\"response\":{{\"id\":\"r{n}\"}}}}\n\n"
            );
            let deltas = [
                "response.output_text.delta",
                "response.output_item.added",
                "response.content_part.added",
                "response.function_call_arguments.delta",
                "response.audio_transcript.delta",
            ];
            for (at, name) in deltas.iter().cycle().take(n % 4 + 1).enumerate() {
                wire.push_str(&format!(
                    "data: {{\"type\":\"{name}\",\"sequence_number\":{},\"delta\":\"part {n}-{at}\"}}\n\n",
                    at + 1
                ));
            }
            wire.push_str(&format!(
                "data: {{\"type\":\"response.completed\",\"sequence_number\":99,\"response\":{{\"id\":\"r{n}\",\"status\":\"completed\"}}}}\n\n"
            ));
            wire
        }
        _ => {
            let mut wire = format!(
                "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"m{n}\",\"model\":\"m\",\"usage\":{{\"input_tokens\":{n}}}}}}}\n\n"
            );
            wire.push_str(
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            );
            for part in 0..=n % 3 {
                wire.push_str(&format!(
                    "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"hello {n}-{part}\"}}}}\n\n"
                ));
            }
            if n.is_multiple_of(3) {
                wire.push_str("event: ping\ndata: {\"type\":\"ping\"}\n\n");
            }
            wire.push_str(&format!(
                "event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":{n}}}}}\n\n"
            ));
            wire.push_str("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
            wire
        }
    }
}

/// Made-up frames through the real relay — every hostile
/// framing of the gate fuzz, one stream each: none of the marked words
/// reaches any receiver, neither the client nor the request log.
#[tokio::test]
async fn route_r8_fuzz_frames_pass_no_word_to_any_receiver() {
    let hostile: [&str; 29] = [
        r#"{"choices":[{"error":{"message":"zirconium quartzite"}}]}"#,
        r#"{"error":{"message":"zirconium quartzite user_acct_99","code":500},}"#,
        r#"{"error":{"message":"zirconium quartzite user_acct_99"#,
        "upstream error: zirconium quartzite user_acct_99",
        r#"{"error":{"message":"zirconium \q quartzite"}}"#,
        "data: {\"error\":{\"message\":\"kvetching\"}}",
        r#"[{"error":{"message":"zirconium quartzite"}}]"#,
        r#"{"object":"error","message":"zirconium quartzite"}"#,
        r#"{"type":"error","error":{"type":"api_error","message":"zirconium"}}"#,
        "{\"error\":{\"message\":\"line\u{1}end zirconium\"}}",
        "{\"error\":{\"message\":\"nul\u{0}byte zirconium\"}}",
        "zirconium",
        "",
        r#"{"choices":[{"delta":{}}],"error":{"message":"kvetching"}}"#,
        r#"{"type":"response.failed","response":{"error":{"message":"zirconium"}}}"#,
        "\u{FEFF}{\"choices\":[]}",
        "{\"a\":\"b\"c\"}",
        "{\"a\":\"b\\}",
        "{\"a\":\"\\u12\"}",
        "{\"a\":\"\\x41\"}",
        "42",
        "\"just a string zirconium\"",
        "true",
        "null",
        "[DONE",
        "[done]",
        r#"{"type":"error"}"#,
        r#"{"choices":[],"error":false}"#,
        r#"{"error":0}"#,
    ];
    let ordinary: [&str; 12] = [
        r#"{"choices":[{"index":0,"delta":{"content":"hello"}}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":4}}"#,
        r#"{"choices":[{"delta":{}}],"error":null,"id":"c1"}"#,
        "[DONE]",
        r#"{"choices":[{"delta":{"content":"esc \u00e9 \u4e2d"}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1"}]}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        r#"{"choices":[{"delta":{"role":"assistant"}}]}"#,
        r#"{"choices":[{"delta":{"content":""}}]}"#,
        "  [DONE]  ",
        r#"{"choices":[],"usage":{"prompt_tokens":1}}"#,
        r#"{"choices":[{"delta":{"content":"x"},"refusal":null}]}"#,
    ];
    let endings = ["\n", "\r\n", "\r"];
    let mut bodies: Vec<String> = Vec::new();
    for payload in hostile.into_iter().chain(ordinary) {
        for ending in &endings {
            bodies.push(format!("data: {payload}{ending}{ending}"));
        }
        bodies.push(format!("event: note\ndata: {payload}\n\n"));
        bodies.push(format!(": note\ndata: {payload}\n\n"));
    }
    assert_eq!(bodies.len(), 205, "all made-up frames");
    let owned = bodies.clone();
    let stub = Stub::serve(move |call| {
        let body = owned[call - 1].clone();
        async move { body.into_response() }
    })
    .await;
    // Faulted streams charge failures: a high threshold keeps every one
    // of the frames served instead of opening the circuit.
    let mut cfg = config(&[&stub]);
    cfg.server.circuit_failure_threshold = 1000;
    let server = Server::new(cfg).await;
    for (at, body) in bodies.iter().enumerate() {
        let text = drain(server.post("chat/completions", true)).await;
        for marker in ["zirconium", "quartzite", "user_acct_99", "kvetching"] {
            assert!(
                !text.contains(marker),
                "frame {at}: {marker} reached the client: {body:?} -> {text:?}"
            );
        }
        let logged = server.state().request_log.last_error().unwrap_or_default();
        for marker in ["zirconium", "quartzite", "user_acct_99", "kvetching"] {
            assert!(
                !logged.contains(marker),
                "frame {at}: {marker} reached the log: {logged:?}"
            );
        }
    }
    assert_eq!(stub.calls().len(), bodies.len(), "one call a frame");
}

/// A stored response retrieved as a stream comes through the stream gate,
/// and an answer without a body stays one.
#[tokio::test]
async fn route_r8_state_streams_and_empty_answers_pass() {
    let event = "event: response.completed\ndata: {\"type\":\"response.completed\"}\n\n";
    let wire = format!("{event}data: {{\"error\":{{\"message\":\"zirconium\"}}}}\n\n");
    let stub = Stub::serve(move |call| {
        let wire = wire.clone();
        async move {
            match call {
                1 => (StatusCode::OK, r#"{"id":"x"}"#).into_response(),
                2 => ([("content-type", "text/event-stream")], wire).into_response(),
                _ => StatusCode::NO_CONTENT.into_response(),
            }
        }
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let response = server
        .req(Method::GET, "responses/x?stream=true")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let text = response.text().await.unwrap();
    assert!(text.starts_with(event), "{text:?}");
    assert!(!text.contains("zirconium"), "{text:?}");
    let response = server
        .req(Method::DELETE, "responses/x")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}
