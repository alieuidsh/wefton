use super::*;

/// Every fault at every receiver: the client in both forms, the request log,
/// and the response headers. Only the fault's sentence and fixed type/code go
/// on; the marker in every stub body reaches none of them.
#[tokio::test]
async fn route_each_fault_reaches_every_receiver_as_ours() {
    use crate::provider_error::{ErrorEnd, ProviderFault};
    // Built by hand, the account first: a JSON map would sort its keys.
    let account_first = |padding: &str| {
        format!(
            "{{\"user_id\":\"user_zirconium_account\",\"error\":{{\"message\":\"failed\"}},\"padding\":\"{padding}\"}}"
        )
    };
    let cut_body = account_first(&"p".repeat(2 * 1024 * 1024));
    let broken_body = account_first("abc")[..75].to_owned();
    // (stub status, stub body, broken pipe, client status, the sentence)
    let rows: Vec<(StatusCode, String, bool, StatusCode, &str)> = vec![
        (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"zirconium rate limit exceeded, retry in 5s"}}"#.to_owned(),
            false,
            StatusCode::TOO_MANY_REQUESTS,
            "the provider is busy: its rate limit is reached; ask again later",
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"zirconium slow","code":"insufficient_quota"}}"#.to_owned(),
            false,
            StatusCode::BAD_GATEWAY,
            "the provider's account is spent: add credit or a new key, then ask again",
        ),
        (
            StatusCode::UNAUTHORIZED,
            r#"{"error":{"message":"zirconium bad key"}}"#.to_owned(),
            false,
            StatusCode::BAD_GATEWAY,
            "the provider refused the key: store a working key, then ask again",
        ),
        (
            StatusCode::NOT_FOUND,
            r#"{"error":{"message":"zirconium model m is gone"}}"#.to_owned(),
            false,
            StatusCode::BAD_GATEWAY,
            "the provider has no such model: fix the model name, then ask again",
        ),
        (
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"zirconium maximum context length is 8192","code":"context_length_exceeded"}}"#.to_owned(),
            false,
            StatusCode::BAD_REQUEST,
            "the provider refused the request: the prompt is too long for the model's maximum context length; shorten the conversation and ask again",
        ),
        (
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"zirconium no","code":"content_policy_violation"}}"#.to_owned(),
            false,
            StatusCode::BAD_REQUEST,
            "the provider refused the content: change the request and ask again",
        ),
        (
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"zirconium bad field"}}"#.to_owned(),
            false,
            StatusCode::BAD_REQUEST,
            "the provider refused the request: change the request and ask again",
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"error":{"message":"zirconium boom"}}"#.to_owned(),
            false,
            StatusCode::BAD_GATEWAY,
            "the provider had an internal server error; ask again later",
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            cut_body,
            false,
            StatusCode::BAD_GATEWAY,
            "the provider's error could not be read; ask again later",
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            broken_body,
            true,
            StatusCode::BAD_GATEWAY,
            "the provider's error could not be read; ask again later",
        ),
    ];
    for (at, (status, body, broken, wanted, sentence)) in rows.iter().enumerate() {
        for api in ["chat/completions", "messages"] {
            // A fresh relay per form: the first refusal cools the entry.
            let stub = if *broken {
                broken_stub(*status, Box::leak(body.clone().into_boxed_str())).await
            } else {
                Stub::fixed((*status, body.clone())).await
            };
            let server = Server::new(config(&[&stub])).await;
            let response = if api == "messages" {
                server
                    .req(Method::POST, "messages")
                    .json(&json!({"model":"route","max_tokens":9,
                        "messages":[{"role":"user","content":"hi"}]}))
                    .send()
                    .await
                    .unwrap()
            } else {
                server.post("chat/completions", false).send().await.unwrap()
            };
            assert_eq!(response.status(), *wanted, "row {at} {api}");
            for (name, value) in response.headers() {
                let name = name.as_str();
                assert!(
                    !name.starts_with("anthropic-"),
                    "row {at} {api}: upstream header {name} went on"
                );
                assert!(
                    !name.starts_with("x-")
                        || name == "x-request-id"
                        || name == "x-wefton-dropped-fields",
                    "row {at} {api}: upstream header {name} went on"
                );
                assert!(
                    !value.as_bytes().windows(9).any(|w| w == b"zirconium"),
                    "row {at} {api}: the marker went on in {name}"
                );
            }
            let text = response.text().await.unwrap();
            assert!(
                text.contains(sentence),
                "row {at} {api}: the client gets the sentence: {text}"
            );
            assert!(
                !text.contains("zirconium"),
                "row {at} {api}: the marker got out to the client: {text}"
            );
            if *wanted == StatusCode::BAD_REQUEST {
                let shown: Value = serde_json::from_str(&text).unwrap();
                let fault = ProviderFault::of(status.as_u16(), body, "m", ErrorEnd::Whole, None);
                let expected = if api == "messages" {
                    fault.anthropic()
                } else {
                    fault.openai()
                };
                assert_eq!(shown, expected, "row {at} {api}: the exact form");
                assert_eq!(fault.sentence_en(), *sentence, "row {at}");
            }
            let logged = server.state().request_log.last_error().unwrap_or_default();
            assert!(
                logged.contains(sentence),
                "row {at} {api}: the log keeps the sentence: {logged}"
            );
            assert!(
                !logged.contains("zirconium"),
                "row {at} {api}: the marker got out to the log: {logged}"
            );
        }
    }
}

/// Response headers from upstream: only the allowlist goes on, and numbers
/// only as numbers.
#[tokio::test]
async fn route_upstream_headers_pass_only_the_allowlist() {
    use axum::http::{HeaderName, HeaderValue};
    let stub = Stub::serve(|_| async {
        let mut res = (
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"zirconium bad"}}"#,
        )
            .into_response();
        for (name, value) in [
            ("retry-after", "120"),
            ("ratelimit-remaining", "7"),
            ("x-user-id", "user_zirconium_account"),
            ("x-request-id", "forged-zirconium"),
            ("anthropic-organization-id", "org_zirconium"),
            ("openai-version", "zirconium"),
            ("request-id", "zirconium"),
            ("cache-control", "no-store"),
        ] {
            res.headers_mut().insert(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
        res
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let headers = response.headers();
    assert_eq!(headers.get("retry-after").unwrap(), "120");
    assert_eq!(headers.get("ratelimit-remaining").unwrap(), "7");
    for name in [
        "x-user-id",
        "anthropic-organization-id",
        "openai-version",
        "request-id",
        "cache-control",
    ] {
        assert!(!headers.contains_key(name), "upstream {name} went on");
    }
    // The gateway's own request id stands, never the forged upstream one.
    assert_ne!(
        headers.get("x-request-id").unwrap(),
        "forged-zirconium",
        "a forged upstream id must not win"
    );
    for (name, value) in headers {
        assert!(
            !value.as_bytes().windows(9).any(|w| w == b"zirconium"),
            "the marker went on in {name}"
        );
    }
    // A retry-after that is not a number is dropped, never passed on.
    let stub = Stub::serve(|_| async {
        let mut res = (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"slow"}}"#,
        )
            .into_response();
        res.headers_mut().insert(
            HeaderName::from_static("retry-after"),
            HeaderValue::from_static("soon-zirconium"),
        );
        res
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(
        response
            .headers()
            .get("retry-after")
            .is_none_or(|value| value != "soon-zirconium"),
        "a forged retry-after went on"
    );
}

/// Every fault in the middle of a stream, direct and translated: the
/// provider's error frame is replaced by ours and the stream ends there.
/// Nothing of the frame goes on, not even split across chunks.
#[tokio::test]
async fn route_each_fault_replaces_stream_error_frames() {
    use crate::provider_error::ProviderFault;
    let bodies = [
        r#"{"error":{"message":"zirconium rate limit exceeded","code":429}}"#,
        r#"{"error":{"message":"zirconium slow","code":"insufficient_quota"}}"#,
        r#"{"error":{"message":"zirconium bad key","type":"authentication_error"}}"#,
        r#"{"error":{"message":"zirconium no such model","code":"model_not_found"}}"#,
        r#"{"error":{"message":"zirconium maximum context length is 8192"}}"#,
        r#"{"error":{"message":"zirconium refused","code":"content_policy_violation"}}"#,
        r#"{"error":{"message":"zirconium bad field"}}"#,
        r#"{"error":{"message":"zirconium boom"}}"#,
    ];
    // Direct, both forms: the output is exactly our frame, then the end.
    for (at, body) in bodies.iter().enumerate() {
        let fault = ProviderFault::of_frame(body, "m");
        for anthropic in [false, true] {
            let frame = if anthropic {
                format!("event: error\ndata: {body}\n\n")
            } else {
                format!("data: {body}\n\n")
            };
            let stub = Stub::fixed(frame).await;
            let mut cfg = config(&[&stub]);
            if anthropic {
                cfg.providers[0].api = config::ApiFormat::Anthropic;
            }
            let server = Server::new(cfg).await;
            let text = if anthropic {
                server
                    .req(Method::POST, "messages")
                    .json(&json!({"model":"route","max_tokens":9,
                        "messages":[{"role":"user","content":"hi"}],"stream":true}))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap()
            } else {
                drain(server.post("chat/completions", true)).await
            };
            let expected = if anthropic {
                format!("event: error\ndata: {}\n\n", fault.anthropic())
            } else {
                format!("data: {}\n\n", fault.openai())
            };
            assert_eq!(text, expected, "row {at} anthropic={anthropic}");
        }
    }
    // Translated, sampled both directions: our form is in the stream, the
    // marker is not. Translators classify without the model name.
    for body in [bodies[4], bodies[1], bodies[7]] {
        let fault = ProviderFault::of_frame(body, "");
        // OpenAI upstream, Anthropic client.
        let stub = Stub::fixed(format!("data: {body}\n\n")).await;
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
        assert!(
            text.contains(&fault.anthropic().to_string()),
            "openai->anthropic: our frame missing: {text}"
        );
        assert!(!text.contains("zirconium"), "openai->anthropic: {text}");
        // Anthropic upstream, OpenAI client: the frame wears the
        // Anthropic shape, with the same hostile words inside.
        let parsed: Value = serde_json::from_str(body).unwrap();
        let wrapped = json!({"type": "error", "error": parsed["error"]}).to_string();
        let wrapped_fault = ProviderFault::of_frame(&wrapped, "");
        assert_eq!(
            wrapped_fault.openai(),
            fault.openai(),
            "the same fault in both shapes"
        );
        let stub = Stub::fixed(format!("event: error\ndata: {wrapped}\n\n")).await;
        let mut cfg = config(&[&stub]);
        cfg.providers[0].api = config::ApiFormat::Anthropic;
        let server = Server::new(cfg).await;
        let text = drain(server.post("chat/completions", true)).await;
        assert!(
            text.contains(&fault.openai().to_string()),
            "anthropic->openai: our frame missing: {text}"
        );
        assert!(!text.contains("zirconium"), "anthropic->openai: {text}");
    }
}

/// A refusal of a state lookup: read with a limit, answered only from the
/// fault — and a stored object is never called a model.
#[tokio::test]
async fn state_owner_refusals_come_from_the_fault() {
    use crate::provider_error::{ErrorEnd, ProviderFault};
    let big = format!(
        "{{\"user_id\":\"user_zirconium_account\",\"error\":{{\"message\":\"failed\"}},\"padding\":\"{}\"}}",
        "p".repeat(2 * 1024 * 1024)
    );
    for (status, body, end) in [
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"error":{"message":"zirconium boom"}}"#.to_owned(),
            ErrorEnd::Whole,
        ),
        (
            StatusCode::NOT_FOUND,
            r#"{"error":{"message":"zirconium gone"}}"#.to_owned(),
            ErrorEnd::Whole,
        ),
        (StatusCode::INTERNAL_SERVER_ERROR, big, ErrorEnd::Cut),
    ] {
        let owned = body.clone();
        let stub = Stub::serve(move |call| {
            let owned = owned.clone();
            async move {
                if call == 1 {
                    // The discovery probe finds the owner.
                    (StatusCode::OK, r#"{"id":"x"}"#).into_response()
                } else {
                    (status, owned).into_response()
                }
            }
        })
        .await;
        let server = Server::new(config(&[&stub])).await;
        let response = server.req(Method::GET, "responses/x").send().await.unwrap();
        assert_eq!(response.status(), status);
        let text = response.text().await.unwrap();
        let fault = ProviderFault::of(status.as_u16(), &body, "", end, None).for_state();
        assert_eq!(text, fault.openai().to_string(), "the exact form");
        assert!(!text.contains("zirconium"), "the marker got out: {text}");
        let logged = server.state().request_log.last_error().unwrap_or_default();
        assert_eq!(logged, fault.sentence_en(), "the log keeps the sentence");
        assert_eq!(stub.calls().len(), 2, "probe and forward");
    }
}
