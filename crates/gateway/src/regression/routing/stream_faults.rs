use super::*;

/// Every odd error frame in a direct stream ends it with
/// our fault frame — malformed JSON, a cut frame, plain text, a bad
/// escape, an array, an `object` error, a BOM, an interior CR — while an
/// ordinary chunk with `"error":null` passes untouched.
#[tokio::test]
async fn route_r8_odd_error_frames_become_our_fault() {
    let ordinary = "data: {\"choices\":[{\"delta\":{\"content\":\"part one\"}}]}\n\n";
    // (name, hostile frame bytes after one ordinary chunk)
    let hostile: Vec<(&str, String)> = vec![
        (
            "malformed",
            "data: {\"error\":{\"message\":\"zirconium quartzite user_acct_99\",\"code\":500},}\n\n"
                .to_owned(),
        ),
        (
            "cut",
            "data: {\"error\":{\"message\":\"zirconium quartzite user_acct_99\n\n".to_owned(),
        ),
        (
            "plain",
            "data: upstream error: zirconium quartzite user_acct_99\n\n".to_owned(),
        ),
        (
            "escape",
            "data: {\"error\":{\"message\":\"zirconium \\q quartzite\"}}\n\n".to_owned(),
        ),
        (
            "array",
            "data: [{\"error\":{\"message\":\"zirconium quartzite\"}}]\n\n".to_owned(),
        ),
        (
            "object_error",
            "data: {\"object\":\"error\",\"message\":\"zirconium quartzite\"}\n\n".to_owned(),
        ),
        (
            "interior_cr",
            ": x\rdata: {\"error\":{\"message\":\"zirconium boom\"}}\n\n".to_owned(),
        ),
    ];
    for (name, frame) in &hostile {
        let stub = Stub::fixed(format!("{ordinary}{frame}")).await;
        let server = Server::new(config(&[&stub])).await;
        let text = drain(server.post("chat/completions", true)).await;
        assert!(
            !text.contains("zirconium")
                && !text.contains("quartzite")
                && !text.contains("user_acct_99"),
            "{name}: a marked word went on: {text:?}"
        );
        assert!(
            text.contains("part one"),
            "{name}: the ordinary chunk is gone: {text:?}"
        );
        assert!(
            text.contains("the provider had an internal server error; ask again later"),
            "{name}: our fault frame is missing: {text:?}"
        );
        let logged = server.state().request_log.last_error().unwrap_or_default();
        assert!(
            !logged.contains("zirconium"),
            "{name}: the marker got out to the log: {logged:?}"
        );
    }
    // A BOM at the start is taken off, then the frame is judged: an
    // error behind it becomes our fault, an answer passes.
    for (name, wire, faults) in [
        (
            "bom_error",
            "\u{FEFF}data: {\"error\":{\"message\":\"zirconium boom\"}}\n\n",
            true,
        ),
        (
            "bom_answer",
            "\u{FEFF}data: {\"choices\":[{\"delta\":{\"content\":\"bom-ok\"}}]}\n\ndata: [DONE]\n\n",
            false,
        ),
    ] {
        let stub = Stub::fixed(wire).await;
        let server = Server::new(config(&[&stub])).await;
        let text = drain(server.post("chat/completions", true)).await;
        assert!(!text.contains("zirconium"), "{name}: {text:?}");
        if faults {
            assert!(text.contains("internal server error"), "{name}: {text:?}");
        } else {
            assert!(text.contains("bom-ok"), "{name}: {text:?}");
        }
    }
    // An ordinary chunk with `"error":null` is no error: it passes, and
    // the stream completes.
    let wire = "data: {\"choices\":[{\"delta\":{\"content\":\"null-ok\"}}],\"error\":null}\n\ndata: [DONE]\n\n";
    let stub = Stub::fixed(wire).await;
    let server = Server::new(config(&[&stub])).await;
    let text = drain(server.post("chat/completions", true)).await;
    assert_eq!(text, wire, "an error:null chunk must pass byte for byte");
    // Translated paths judge the same way: garbage ends the stream with
    // our frame in the client's form, never a word of it.
    let stub = Stub::fixed("data: zirconium not json at all\n\n").await;
    let server = Server::new(config(&[&stub])).await;
    let text = server
        .req(Method::POST, "messages")
        .json(&json!({"model":"route","max_tokens":9,
            "messages":[{"role":"user","content":"hi"}],"stream":true}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!text.contains("zirconium"), "{text:?}");
    assert!(
        text.contains("the provider had an internal server error; ask again later"),
        "{text:?}"
    );
    let stub = Stub::fixed("event: error\ndata: truncated {\"error\":\n\n").await;
    let mut cfg = config(&[&stub]);
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let text = drain(server.post("chat/completions", true)).await;
    assert!(
        text.contains("the provider had an internal server error; ask again later"),
        "{text:?}"
    );
}

/// `response.failed` ends the stream
/// with our frame, and a `response.incomplete` with an error does too.
#[tokio::test]
async fn route_r8_responses_failed_ends_the_stream_with_our_frame() {
    for (name, frame) in [
        (
            "failed",
            "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"id\":\"r1\",\"error\":{\"message\":\"zirconium boom\"}}}\n\n",
        ),
        (
            "incomplete_error",
            "data: {\"type\":\"response.incomplete\",\"response\":{\"id\":\"r1\",\"error\":{\"message\":\"zirconium cut\"}}}\n\n",
        ),
    ] {
        let wire = format!(
            "data: {{\"type\":\"response.created\",\"response\":{{\"id\":\"r1\"}}}}\n\n{frame}"
        );
        let stub = Stub::fixed(wire).await;
        let server = Server::new(config(&[&stub])).await;
        let text = server
            .req(Method::POST, "responses")
            .json(&json!({"model":"route","input":"hi","stream":true}))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(!text.contains("zirconium"), "{name}: {text:?}");
        assert!(
            text.contains("the provider had an internal server error; ask again later"),
            "{name}: our fault frame is missing: {text:?}"
        );
    }
    // A clean `response.incomplete` is an answer: it passes.
    let wire = "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n\
        data: {\"type\":\"response.incomplete\",\"response\":{\"id\":\"r1\",\"error\":null}}\n\n";
    let stub = Stub::fixed(wire).await;
    let server = Server::new(config(&[&stub])).await;
    let text = server
        .req(Method::POST, "responses")
        .json(&json!({"model":"route","input":"hi","stream":true}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(text, wire);
}

/// Context overflow is told in every form the tests know —
/// Anthropic's words, Gemini's words, the exact code — over HTTP and in a
/// stream frame, in both client forms, with the sentence and the code pi
/// compacts by.
#[tokio::test]
async fn route_r8_context_overflow_is_known_in_every_form() {
    use crate::provider_error::ProviderFault;
    // Anthropic's words over HTTP, Anthropic client: 400 with our
    // sentence, which carries what pi matches.
    let body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 208000 tokens > 200000 maximum"}}"#;
    let stub = Stub::fixed((StatusCode::BAD_REQUEST, body)).await;
    let mut cfg = config(&[&stub]);
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let response = server
        .req(Method::POST, "messages")
        .json(&json!({"model":"route","max_tokens":9,"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let shown: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    let fault = ProviderFault::ContextTooLong { status: 400 };
    assert_eq!(shown, fault.anthropic());
    assert!(
        shown["error"]["message"]
            .as_str()
            .unwrap()
            .contains("prompt is too long"),
        "{shown}"
    );
    // Gemini's words over HTTP, OpenAI client: the code pi matches.
    let body = r#"[{"error":{"code":400,"status":"INVALID_ARGUMENT","message":"The input token count (1200000) exceeds the maximum number of tokens allowed (1048576)."}}]"#;
    let stub = Stub::fixed((StatusCode::BAD_REQUEST, body)).await;
    let server = Server::new(config(&[&stub])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let shown: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(shown, fault.openai());
    assert_eq!(shown["error"]["code"], "context_length_exceeded");
    // The exact code over HTTP.
    let body = r#"{"error":{"message":"too long","code":"context_length_exceeded"}}"#;
    let stub = Stub::fixed((StatusCode::BAD_REQUEST, body)).await;
    let server = Server::new(config(&[&stub])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    let shown: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(shown["error"]["code"], "context_length_exceeded");
    // In a stream frame: the message alone carries what pi matches.
    let stub = Stub::fixed(
        "data: {\"choices\":[{\"delta\":{\"content\":\"part\"}}]}\n\n\
         data: {\"error\":{\"message\":\"prompt is too long: 208000 tokens\"}}\n\n",
    )
    .await;
    let server = Server::new(config(&[&stub])).await;
    let text = drain(server.post("chat/completions", true)).await;
    assert!(
        text.contains("the prompt is too long for the model's maximum context length"),
        "{text:?}"
    );
}

/// An Anthropic `api_error` frame is ordinary transient
/// trouble, tried again — never the refused key.
#[tokio::test]
async fn route_r8_api_error_frame_is_server_trouble_not_key() {
    use crate::provider_error::ProviderFault;
    // Translated, as pi meets it: Anthropic upstream, OpenAI client.
    let frame =
        r#"{"type":"error","error":{"type":"api_error","message":"Internal server error"}}"#;
    let fault = ProviderFault::of_frame(frame, "");
    assert_eq!(fault, ProviderFault::ServerTrouble { status: 500 });
    let stub = Stub::fixed(format!("event: error\ndata: {frame}\n\n")).await;
    let mut cfg = config(&[&stub]);
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let text = drain(server.post("chat/completions", true)).await;
    assert!(
        text.contains("the provider had an internal server error; ask again later"),
        "{text:?}"
    );
    for words in ["invalid_api_key", "authentication_error", "refused the key"] {
        assert!(!text.contains(words), "{words} in {text:?}");
    }
    // Direct, and a busy frame beside it: `rate_limit_error` waits.
    for (frame, sentence) in [
        (
            r#"{"error":{"type":"api_error","message":"Internal server error"}}"#,
            "the provider had an internal server error; ask again later",
        ),
        (
            r#"{"error":{"type":"rate_limit_error","message":"slow"}}"#,
            "the provider is busy: its rate limit is reached; ask again later",
        ),
    ] {
        let stub = Stub::fixed(format!("data: {frame}\n\n")).await;
        let server = Server::new(config(&[&stub])).await;
        let text = drain(server.post("chat/completions", true)).await;
        assert!(text.contains(sentence), "{frame}: {text:?}");
    }
}

/// A 200 that is no answer of the route's API becomes the
/// fault — on chat, messages, responses, and state lookups alike. Never
/// a word of the body goes on.
#[tokio::test]
async fn route_r8_200_without_an_answer_becomes_the_fault() {
    use crate::provider_error::ProviderFault;
    // A 200 error with a numeric 500: failover, 502 with one entry.
    let stub = Stub::fixed((
        StatusCode::OK,
        r#"{"error":{"message":"zirconium quartzite user_acct_99","code":500}}"#,
    ))
    .await;
    let server = Server::new(config(&[&stub])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(text.contains("internal server error"), "{text:?}");
    assert!(!text.contains("zirconium"), "{text:?}");
    // A 200 error with a numeric 400: the caller's own fault, served at
    // once in our exact form.
    let body = r#"{"error":{"message":"zirconium bad","code":400}}"#.to_owned();
    let stub = Stub::fixed((StatusCode::OK, body.clone())).await;
    let server = Server::new(config(&[&stub])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let text = response.text().await.unwrap();
    let fault = ProviderFault::of_frame(&body, "m");
    assert_eq!(text, fault.openai().to_string());
    assert!(!text.contains("zirconium"), "{text:?}");
    // A 200 that is plain text, and one that is an array.
    for body in [
        "upstream error: zirconium quartzite user_acct_99".to_owned(),
        r#"[{"error":{"message":"zirconium"}}]"#.to_owned(),
        r#"{"choices":[{"error":{"message":"zirconium"}}]}"#.to_owned(),
    ] {
        let stub = Stub::fixed((StatusCode::OK, body)).await;
        let server = Server::new(config(&[&stub])).await;
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let text = response.text().await.unwrap();
        assert!(!text.contains("zirconium"), "{text:?}");
    }
    // The messages route: a 200 error answer becomes the fault.
    let stub = Stub::fixed((
        StatusCode::OK,
        r#"{"type":"error","error":{"type":"api_error","message":"zirconium boom"}}"#,
    ))
    .await;
    let mut cfg = config(&[&stub]);
    cfg.providers[0].api = config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let response = server
        .req(Method::POST, "messages")
        .json(&json!({"model":"route","max_tokens":9,"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(text.contains("internal server error"), "{text:?}");
    assert!(!text.contains("zirconium"), "{text:?}");
    // The responses route: a 200 error answer becomes the fault.
    let stub = Stub::fixed((StatusCode::OK, r#"{"error":{"message":"zirconium boom"}}"#)).await;
    let server = Server::new(config(&[&stub])).await;
    let response = server
        .req(Method::POST, "responses")
        .json(&json!({"model":"route","input":"hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(!text.contains("zirconium"), "{text:?}");
    // A state lookup whose 2xx holds an error: our fault, exact.
    let stub = Stub::serve(|call| async move {
        if call == 1 {
            (StatusCode::OK, r#"{"id":"x"}"#).into_response()
        } else {
            (StatusCode::OK, r#"{"error":{"message":"zirconium boom"}}"#).into_response()
        }
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let response = server.req(Method::GET, "responses/x").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let text = response.text().await.unwrap();
    let fault = ProviderFault::ServerTrouble { status: 500 };
    assert_eq!(text, fault.openai().to_string());
    assert!(!text.contains("zirconium"), "{text:?}");
}
