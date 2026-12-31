//! Routing behind one model name: failover, compat-as-data, usage honesty.
use super::*;
use axum::body::Bytes;

const CHAT_OK: &str = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120}}"#;
const RESPONSES_OK: &str = r#"{"id":"resp_x","object":"response","created_at":1,"model":"m","status":"completed","output":[{"type":"message","id":"m1","role":"assistant","content":[{"type":"output_text","text":"served"}]}],"usage":{"input_tokens":100,"output_tokens":20,"total_tokens":120}}"#;

/// A stub that records full request bodies.
struct BodyStub {
    addr: SocketAddr,
    bodies: Arc<Mutex<Vec<String>>>,
}

impl BodyStub {
    async fn ok() -> Self {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let seen = bodies.clone();
        let app = axum::Router::new().fallback(
            move |_method: Method, _uri: axum::http::Uri, body: Bytes| {
                let seen = seen.clone();
                async move {
                    seen.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&body).into_owned());
                    (StatusCode::OK, CHAT_OK).into_response()
                }
            },
        );
        tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        });
        Self { addr, bodies }
    }

    async fn ok_with(reply: &'static str) -> Self {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let seen = bodies.clone();
        let app = axum::Router::new().fallback(
            move |_method: Method, _uri: axum::http::Uri, body: Bytes| {
                let seen = seen.clone();
                async move {
                    seen.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&body).into_owned());
                    (StatusCode::OK, reply).into_response()
                }
            },
        );
        tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        });
        Self { addr, bodies }
    }

    async fn failing() -> Self {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let seen = bodies.clone();
        let app = axum::Router::new().fallback(
            move |_method: Method, _uri: axum::http::Uri, body: Bytes| {
                let seen = seen.clone();
                async move {
                    seen.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&body).into_owned());
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        r#"{"error":{"message":"boom"}}"#,
                    )
                        .into_response()
                }
            },
        );
        tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        });
        Self { addr, bodies }
    }

    fn bodies(&self) -> Vec<String> {
        self.bodies.lock().unwrap().clone()
    }
}

/// A 400 that says the request is not allowed in this form (pi sends
/// `store:false`, Gemini answers `Unknown name "store"`) is passed to the
/// client as-is and never charges the entry's circuit.
#[tokio::test]
async fn route_form_400_passes_through_without_circuit_charge() {
    let form_400 = (
        StatusCode::BAD_REQUEST,
        r#"{"error":{"message":"Unknown name \"store\": cannot bind"}}"#,
    );
    let stub = Stub::serve(move |call| async move {
        if call <= 3 {
            form_400.into_response()
        } else {
            (StatusCode::OK, CHAT_OK).into_response()
        }
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    for _ in 0..3 {
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let state = server.state();
    let provider = &state.providers[0];
    assert_eq!(
        *provider
            .model_health
            .get("m")
            .consecutive_failures
            .read()
            .await,
        0
    );
    assert!(matches!(
        *provider.model_health.get("m").circuit.read().await,
        crate::state::CircuitState::Closed
    ));
    // The entry still serves: three form errors did not switch it off.
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
}

/// An unknown model (404) fails over to the next entry and closes only
/// that entry, never the whole provider.
#[tokio::test]
async fn route_unknown_model_404_fails_over_entry_scoped() {
    let missing = Stub::fixed((
        StatusCode::NOT_FOUND,
        r#"{"error":{"message":"model not found"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&missing, &good])).await;
    for _ in 0..4 {
        let body = drain(server.post("chat/completions", false)).await;
        assert!(body.contains("served"), "{body}");
    }
    // Three failures closed the entry, so the fourth request skipped it.
    assert_eq!(missing.calls().len(), 3);
    assert_eq!(good.calls().len(), 4);
    let state = server.state();
    let provider = &state.providers[0];
    // The entry's own circuit opened; the provider scope stayed healthy.
    assert!(matches!(
        *provider.model_health.get("m").circuit.read().await,
        crate::state::CircuitState::Open { .. }
    ));
    assert!(matches!(
        *provider.circuit.read().await,
        crate::state::CircuitState::Closed
    ));
    assert_eq!(*provider.consecutive_failures.read().await, 0);
    // The next request skips the closed entry and still succeeds.
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(missing.calls().len(), 3, "closed entry was tried again");
}

/// A spent account (402) ends the use of its entry: the request fails over
/// at once, the failure counts (no rate window: the entry is asked again at
/// once), and with no entry left the answer names the spent account and what
/// a person does next. Never busy, never waited for.
#[tokio::test]
async fn route_spent_limit_402_ends_the_entry_with_its_own_sentence() {
    let spent = Stub::fixed((
        StatusCode::PAYMENT_REQUIRED,
        r#"{"error":{"message":"quota spent"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&spent, &good])).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(good.calls().len(), 1);
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(spent.calls().len(), 2, "no rate window for a spent entry");
    let provider = &server.state().providers[0];
    let health = provider.model_health.get("m");
    assert_eq!(*health.consecutive_failures.read().await, 2, "it counts");
    assert!(
        health.rate_limited_until.read().await.is_none(),
        "nobody waits for it"
    );
    assert!(matches!(
        *health.circuit.read().await,
        crate::state::CircuitState::Closed
    ));
    // No entry left: 502 with the spent sentence and its next step, and no
    // Retry-After to wait for.
    let solo = Server::new(config(&[&spent])).await;
    let response = solo.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(response.headers().get("retry-after").is_none());
    let body = response.text().await.unwrap();
    for words in [
        "p0/m account spent (status 402: the provider's account is spent: add credit or a new key, then ask again)",
        "add credit to the account or store a new key",
        "wefton api-route set --provider p0",
        "then ask again",
    ] {
        assert!(body.contains(words), "{words} in {body}");
    }
}

#[tokio::test]
async fn anthropic_credit_refusal_fails_over_to_another_entry() {
    let spent = Stub::fixed((StatusCode::BAD_REQUEST,
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the API."}}"#)).await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&spent, &good])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.text().await.unwrap().contains("served"));
    assert_eq!(good.calls().len(), 1);
}

#[tokio::test]
async fn ambiguous_quota_429_stays_a_temporary_hold() {
    let limited = Stub::fixed((StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"You exceeded your current quota, please check your plan and billing details."}}"#)).await;
    let server = Server::new(config(&[&limited])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("gateway_route_busy") && !text.contains("account spent"),
        "{text}"
    );
}

/// A 429 that says the quota is exhausted ends the entry like a 402: with an
/// answer already in the turn the relay still does not wait for it.
#[tokio::test]
async fn route_spent_quota_429_ends_the_entry_without_a_wait() {
    use crate::budget::TurnBudget;
    let spent = Stub::serve(|call| async move {
        if call == 1 {
            return (StatusCode::OK, CHAT_OK).into_response();
        }
        (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"You exceeded your current quota, check billing","code":"insufficient_quota"}}"#,
        )
            .into_response()
    })
    .await;
    let server = Server::new(config(&[&spent])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    assert!(drain(server.post("chat/completions", false))
        .await
        .contains("served"));
    assert!(budget.answered());
    let start = std::time::Instant::now();
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(60),
        "no waiting in a circle"
    );
    assert!(response.headers().get("retry-after").is_none());
    assert!(budget.busy().is_none(), "never busy");
    let body = response.text().await.unwrap();
    assert!(body.contains("account spent (status 429"), "{body}");
    assert!(body.contains("api-route set --provider p0"), "{body}");
    // Asked again at once: no rate window.
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(spent.calls().len(), 3);
}

/// An error body cut at the 1 MiB read limit is told as unreadable, never
/// its beginning: the beginning can name the person's account. Both where
/// the refusal passes back as-is and where the route answers.
#[tokio::test]
async fn route_error_body_cut_at_1mib_is_unreadable() {
    for (status, wanted) in [
        (StatusCode::BAD_REQUEST, StatusCode::BAD_REQUEST),
        (StatusCode::INTERNAL_SERVER_ERROR, StatusCode::BAD_GATEWAY),
    ] {
        // Built by hand, the account first: a JSON map would sort its keys.
        let body = format!(
            "{{\"user_id\":\"user_made_up_account\",\"error\":{{\"message\":\"failed\"}},\"padding\":\"{}\"}}",
            "p".repeat(2 * 1024 * 1024)
        );
        let stub = Stub::fixed((status, body)).await;
        let server = Server::new(config(&[&stub])).await;
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status(), wanted);
        let text = response.text().await.unwrap();
        assert!(text.contains("could not be read"), "{status}: {text}");
        assert!(
            !text.contains("user_made_up_account"),
            "{status}: the account got out"
        );
    }
}

/// A stub that dies mid-body: it answers with a long Content-Length, sends a
/// prefix, and closes the connection, as a provider that is cut off.
async fn broken_stub(status: StatusCode, prefix: &'static str) -> Stub {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let hits = Arc::new(std::sync::Mutex::new(Vec::new()));
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = socket.accept().await else {
                break;
            };
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match stream.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(count) => {
                        raw.extend_from_slice(&chunk[..count]);
                        if raw.windows(4).any(|part| part == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
                if raw.len() > 64 * 1024 {
                    break;
                }
            }
            let head = format!(
                "HTTP/1.1 {} {}\r\nContent-Length: 4096\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
                status.as_u16(),
                status.canonical_reason().unwrap_or("Error")
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(prefix.as_bytes()).await;
            // The connection ends here: a prefix of the 4096 bytes is sent.
        }
    });
    Stub { addr, hits }
}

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

/// Forty hostile error bodies and streams: malformed JSON, nested JSON, long
/// type/code, control and bidi characters, links, account names, keys. NOT ONE
/// of their words of more than 5 letters appears at any receiver: the client
/// answer, the request log, or the replaced stream. What a receiver may say
/// comes only from our own rendered vocabulary.
#[tokio::test]
async fn route_hostile_error_bodies_and_streams_pass_no_word() {
    use crate::provider_error::ProviderFault;
    use std::collections::HashSet;
    // Every fault we render, in every shape a receiver may carry.
    let faults = [
        ProviderFault::Busy {
            status: 429,
            retry_after_secs: None,
        },
        ProviderFault::Busy {
            status: 429,
            retry_after_secs: Some(120),
        },
        ProviderFault::UsedUp { status: 429 },
        ProviderFault::KeyRefused { status: 401 },
        ProviderFault::ModelUnknown { status: 404 },
        ProviderFault::ContextTooLong { status: 400 },
        ProviderFault::ContentRefused { status: 400 },
        ProviderFault::RequestRefused { status: 400 },
        ProviderFault::ServerTrouble { status: 500 },
        ProviderFault::Unreadable { status: 502 },
    ];
    let mut ours: Vec<String> = faults
        .iter()
        .flat_map(|fault| {
            [
                fault.openai().to_string(),
                fault.anthropic().to_string(),
                fault.sentence_en(),
                fault.sentence_zh().to_owned(),
            ]
        })
        .collect();
    // The stream worker's own static log words, never provider text.
    ours.push("stream failed".to_owned());
    ours.push("downstream went away".to_owned());
    let sentences: HashSet<String> = faults.iter().map(|fault| fault.sentence_en()).collect();
    let forms: HashSet<String> = faults
        .iter()
        .map(|fault| fault.openai().to_string())
        .collect();
    let words_over_5 = |text: &str| {
        text.split(|c: char| !c.is_ascii_alphabetic())
            .filter(|word| word.len() > 5)
            .map(str::to_lowercase)
            .collect::<HashSet<_>>()
    };
    let allowed: HashSet<String> = ours.iter().flat_map(|text| words_over_5(text)).collect();
    // Forty hostile bodies. `streamable` ones are valid error events and also
    // run as a direct stream frame; the rest only as an HTTP refusal.
    let long_type = "z".repeat(4000);
    let long_code = "q".repeat(4000);
    let bodies: Vec<(String, bool)> = vec![
        // Malformed JSON.
        (
            r#"{"error":{"code":400,"message":"{\"user_id\":\"user_zirconium\"}"#.to_owned(),
            false,
        ),
        (
            r#"{"error": {"message": 'single quoted zirconium'}}"#.to_owned(),
            false,
        ),
        (
            r#"{"error":{"message":"zirconium trailing",}}"#.to_owned(),
            false,
        ),
        (
            r#"{"error":{"message":NaN,"user":"zirconium"}}"#.to_owned(),
            false,
        ),
        // Not an error shape at all.
        (r#"{"user_id":"user_zirconium_account"}"#.to_owned(), false),
        (
            "\u{feff}".to_owned() + r#"{"error":{"message":"zirconium bom"}}"#,
            false,
        ),
        // Nested JSON in the message.
        (
            r#"{"error":{"message":{"nested":{"deep":"zirconium"}}}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":[{"msg":"zirconium first"},{"msg":"kvetching second"}]}}"#
                .to_owned(),
            true,
        ),
        // Long type and code.
        (
            format!(r#"{{"error":{{"message":"wobblefix","type":"{long_type}"}}}}"#),
            true,
        ),
        (
            format!(r#"{{"error":{{"message":"quuxhorn","code":"{long_code}"}}}}"#),
            true,
        ),
        // Literal control characters (invalid JSON on the wire).
        (
            "{\"error\":{\"message\":\"zirconium\u{1b}[31mred\u{1b}[0m\"}}".to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"zirconium\u{7}bell\u{0}null\"}}".to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"zirconium\u{7f}del\"}}".to_owned(),
            true,
        ),
        // Bidi characters.
        (
            "{\"error\":{\"message\":\"quuxhorn\u{2028}para\u{2029}sep\"}}".to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"blargonaut\u{202e}rtl\"}}".to_owned(),
            true,
        ),
        // Links and addresses.
        (
            r#"{"error":{"message":"see https://kvetching.test/zirconium?token=wobblefix"}}"#
                .to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"mail wobblefix@kvetching.test about zirconium"}}"#.to_owned(),
            true,
        ),
        // Account names, org ids, keys.
        (
            r#"{"error":{"message":"user_zirconium_account failed"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"org_quuxhorn_99 overspent on zirconium"}}"#.to_owned(),
            true,
        ),
        (
            concat!(
                r#"{"error":{"message":"key "#,
                "s",
                "k-",
                "0123456789abcdefghijklmnop",
                r#" rejected"}}"#
            )
            .to_owned(),
            true,
        ),
        // Hostile fields beside the message.
        (
            r#"{"error":{"message":"bad","param":"zirconium_param"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"bad","type":"zirconium_error"}}"#.to_owned(),
            true,
        ),
        // Not JSON.
        (
            "<html><body>zirconium bad gateway</body></html>".to_owned(),
            false,
        ),
        ("\u{feff}<html>zirconium</html>".to_owned(), false),
        ("zirconium plain refusal without json".to_owned(), false),
        // Empty and wrong-typed messages.
        (
            r#"{"error":{"message":"","code":"zirconium_empty"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":42,"code":400},"zirconium_note":1}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":null,"Detail":"zirconium detail"}}"#.to_owned(),
            true,
        ),
        // The request quoted beside and inside the message.
        (
            r#"{"error":{"message":"ok","request":"zirconium quoted request"}}"#.to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"said \\\"zirconium quoted\\\" loudly\"}}".to_owned(),
            true,
        ),
        // Other error shapes.
        (r#"{"error":"zirconium string error"}"#.to_owned(), true),
        (
            r#"{"type":"error","error":{"type":"kvetching_error","message":"zirconium down"}}"#
                .to_owned(),
            true,
        ),
        // Escaped whitespace in the message.
        (
            "{\"error\":{\"message\":\"line one\\nline zirconium two\"}}".to_owned(),
            true,
        ),
        (
            "{\"error\":{\"message\":\"tab\\there zirconium\"}}".to_owned(),
            true,
        ),
        // Look-alike letters, duplicate and capitalized keys.
        (
            r#"{"error":{"message":"fancy letters"},"code":"wobblefix"}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"duplicate","message":"zirconium wins"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"Error":{"Message":"zirconium capitalized"}}"#.to_owned(),
            false,
        ),
        // Signals that still classify, without copying a word.
        (
            r#"{"error":{"message":"model 'tiny-zirconium' not found"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"maximum context length zirconium exceeded"}}"#.to_owned(),
            true,
        ),
        (
            r#"{"error":{"message":"slow","code":"insufficient_quota_zirconium"}}"#.to_owned(),
            false,
        ),
    ];
    assert_eq!(bodies.len(), 40, "forty hostile bodies");
    for (at, (body, streamable)) in bodies.iter().enumerate() {
        let markers: HashSet<String> = words_over_5(body).difference(&allowed).cloned().collect();
        assert!(!markers.is_empty(), "row {at} needs its own marker");
        // As an HTTP refusal: the answer is one of our forms or names one of
        // our sentences, and no marker reaches the client or the log.
        let stub = Stub::fixed((StatusCode::BAD_REQUEST, body.clone())).await;
        let server = Server::new(config(&[&stub])).await;
        let response = server.post("chat/completions", false).send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        let logged = server.state().request_log.last_error().unwrap_or_default();
        if status == StatusCode::BAD_REQUEST {
            assert!(forms.contains(&text), "row {at}: not our form: {text}");
        } else {
            assert!(
                sentences.iter().any(|sentence| text.contains(sentence)),
                "row {at}: no sentence of ours: {text}"
            );
        }
        assert!(text.len() < 4096, "row {at}: too long: {}", text.len());
        for out in [&text, &logged] {
            for marker in &markers {
                assert!(!out.contains(marker), "row {at}: {marker} got out: {out}");
            }
            assert!(
                out.chars().all(|c| !c.is_control()
                    && !matches!(
                        c,
                        '\u{2028}' | '\u{2029}' | '\u{202e}' | '\u{2066}'..='\u{2069}'
                    )),
                "row {at}: control or bidi characters got out: {out:?}"
            );
        }
        // As a direct stream frame: replaced by our frame, then the end.
        if *streamable {
            let frame: String = body
                .split('\n')
                .map(|line| format!("data: {line}\n"))
                .collect::<String>()
                + "\n";
            let stub = Stub::fixed(frame).await;
            let server = Server::new(config(&[&stub])).await;
            let text = drain(server.post("chat/completions", true)).await;
            let fault = ProviderFault::of_frame(body, "m");
            assert_eq!(
                text,
                format!("data: {}\n\n", fault.openai()),
                "row {at}: not our frame"
            );
            let logged = server.state().request_log.last_error().unwrap_or_default();
            for out in [&text, &logged] {
                for marker in &markers {
                    assert!(!out.contains(marker), "row {at}: {marker} got out: {out}");
                }
            }
        }
    }
}

/// Tokens a failed attempt reports are kept, but the request counts once.
#[tokio::test]
async fn route_failed_attempt_usage_is_kept_and_counted_once() {
    use crate::budget::{DayLedger, TurnBudget};
    struct Open;
    impl DayLedger for Open {
        fn take(&self, _need: u64, want: u64) -> u64 {
            want
        }
        fn correct(&self, _delta: i64) {}
        fn limit(&self) -> Option<u64> {
            Some(u64::MAX)
        }
    }
    let flaky = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"},"usage":{"prompt_tokens":5,"completion_tokens":7}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&flaky, &good])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(Open)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!(totals.input, 105);
    assert_eq!(totals.output, 27);
}

/// A provider that speaks for itself: `answers` says for each connection how
/// many requests it answers; the next one on it is read and gets no answer, as
/// from a provider that closes a kept connection.
fn abrupt(answers: &'static [usize]) -> (Stub, Arc<std::sync::Mutex<usize>>) {
    use std::io::{Read as _, Write as _};
    fn request(socket: &mut std::net::TcpStream) -> bool {
        let mut read = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match socket.read(&mut chunk) {
                Ok(count) if count > 0 => read.extend_from_slice(&chunk[..count]),
                _ => return false,
            }
            let text = String::from_utf8_lossy(&read).to_lowercase();
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|length| length.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if body.len() >= length {
                return true;
            }
        }
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(0));
    let count = seen.clone();
    std::thread::spawn(move || {
        for (at, socket) in listener.incoming().enumerate() {
            let mut socket = socket.unwrap();
            let count = count.clone();
            let mut left = answers[at.min(answers.len() - 1)];
            std::thread::spawn(move || {
                while request(&mut socket) {
                    *count.lock().unwrap() += 1;
                    if left == 0 {
                        return;
                    }
                    left -= 1;
                    let answer = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{CHAT_OK}",
                        CHAT_OK.len()
                    );
                    socket.write_all(answer.as_bytes()).unwrap();
                }
            });
        }
    });
    let hits = Arc::new(std::sync::Mutex::new(Vec::new()));
    (Stub { addr, hits }, seen)
}

/// A provider closes the connection it kept, just as the next request comes:
/// that request must not be lost with it, nor be sent twice.
#[tokio::test]
async fn a_kept_connection_that_the_provider_closes_loses_no_request() {
    let (provider, asked) = abrupt(&[1]);
    let server = Server::new(config(&[&provider])).await;
    for turn in 1..=3 {
        let response = server.post("chat/completions", false).send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "request {turn}: {text}");
        assert_eq!(*asked.lock().unwrap(), turn, "each request once");
    }
}

/// A provider that ends the connection without an answer: the next entry serves,
/// and alone it is named with the cause, not with an address.
#[tokio::test]
async fn a_provider_that_gives_no_answer_hands_over_and_names_the_cause() {
    let (silent, _) = abrupt(&[0]);
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&silent, &good])).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");

    let server = Server::new(config(&[&silent])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("upstream request failed before a complete response"),
        "the stable diagnostic: {text}"
    );
    assert!(
        !text.contains("connection closed before message completed"),
        "raw error chain leaked: {text}"
    );
    assert!(!text.contains("http://"), "no address: {text}");
}

#[tokio::test]
async fn tls_negotiation_failure_has_a_bounded_diagnostic() {
    let plain_http = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut settings = config(&[&plain_http]);
    settings.providers[0].base_url = format!("https://{}/v1/", plain_http.addr);
    let server = Server::new(settings).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = response.text().await.unwrap();
    assert!(
        body.contains("upstream connection or TLS negotiation failed"),
        "{body}"
    );
    assert!(
        !body.contains("invalid peer certificate") && !body.contains("client error (Connect)"),
        "{body}"
    );
}

const NO_SUCH_MODEL: &str =
    r#"{"error":{"message":"m is not a valid model ID","code":400},"user_id":"user_made_up"}"#;

/// OpenRouter says it with a 400: the next entry serves.
#[tokio::test]
async fn route_unknown_model_400_fails_over() {
    let missing = Stub::fixed((StatusCode::BAD_REQUEST, NO_SUCH_MODEL)).await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&missing, &good])).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
}

/// An error that goes to the agent carries only the fault's sentence,
/// whether it is passed back or named at the end of the route.
#[tokio::test]
async fn the_account_in_a_providers_error_never_reaches_the_agent() {
    let refused = r#"{"error":{"message":"bad field","code":400,"metadata":{"user":"user_made_up"}},"user_id":"user_made_up"}"#;
    let wordless = r#"{"user_id":"user_made_up"}"#;
    for (status, body, wanted, said) in [
        (
            400,
            refused,
            400,
            "the provider refused the request: change the request and ask again",
        ),
        (
            400,
            NO_SUCH_MODEL,
            502,
            "the provider has no such model: fix the model name, then ask again",
        ),
        (
            500,
            wordless,
            502,
            "the provider had an internal server error; ask again later",
        ),
        (
            400,
            wordless,
            400,
            "the provider refused the request: change the request and ask again",
        ),
    ] {
        let stub = Stub::fixed((StatusCode::from_u16(status).unwrap(), body)).await;
        let server = Server::new(config(&[&stub])).await;
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status().as_u16(), wanted, "{body}");
        let text = response.text().await.unwrap();
        assert!(text.contains(said), "{text}");
        assert!(!text.contains("user_made_up"), "{text}");
    }
}

/// An entry that failed so often that it rests is still named with what it
/// failed with, not only as resting.
#[tokio::test]
async fn an_entry_that_rests_is_named_with_its_failure() {
    use crate::budget::TurnBudget;
    let gone = Stub::fixed((StatusCode::BAD_REQUEST, NO_SUCH_MODEL)).await;
    let limited = Stub::fixed((
        StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"slow down"}}"#,
    ))
    .await;
    let server = Server::new(config(&[&gone, &limited])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    for _ in 0..5 {
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    }
    assert!(gone.calls().len() < 5, "the entry rests by now");
    let busy = budget.busy().unwrap();
    assert!(busy.others.contains("cooling"), "{}", busy.others);
    assert!(
        busy.others
            .contains("the provider has no such model: fix the model name, then ask again"),
        "{}",
        busy.others
    );
    assert!(
        busy.others_zh.contains("供應商沒有此模型"),
        "{}",
        busy.others_zh
    );
}

#[tokio::test]
async fn gateway_busy_message_uses_the_bounded_retry_time() {
    let timed = Stub::serve(|_| async move {
        let mut res = (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"slow down"}}"#,
        )
            .into_response();
        res.headers_mut().insert(
            "retry-after",
            axum::http::HeaderValue::from_static("99999999"),
        );
        res
    })
    .await;
    let server = Server::new(config(&[&timed])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let text = response.text().await.unwrap();
    assert!(text.contains("3600 seconds"), "{text}");
    assert!(!text.contains("99999999"), "{text}");
}

/// The route is busy: 429 with the first time an entry comes back. The turn's
/// owner learns which provider named a time; a served request ends it.
#[tokio::test]
async fn a_busy_route_answers_429_with_a_time_until_an_entry_serves() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    let timed = Stub::serve(|call| async move {
        if call > 1 {
            return (StatusCode::OK, CHAT_OK).into_response();
        }
        let mut res = Response::new(Body::from(r#"{"error":{"message":"slow down"}}"#));
        *res.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        res.headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static("1"));
        res
    })
    .await;
    let untimed = Stub::fixed((
        StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"slow down"}}"#,
    ))
    .await;
    let gone = Stub::fixed((StatusCode::BAD_REQUEST, NO_SUCH_MODEL)).await;
    let server = Server::new(config(&[&gone, &timed, &untimed])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    for _ in 0..2 {
        let response = server.post("chat/completions", false).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()["retry-after"], "1");
        let text = response.text().await.unwrap();
        assert!(text.contains("gateway_route_busy"), "{text}");
        let busy = budget.busy().expect("the route is busy");
        assert_eq!(busy.named, Some(1));
        assert!(busy.unnamed);
    }
    assert_eq!(timed.calls().len(), 1, "nobody is asked before the time");
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(budget.busy(), None);
}

/// After an answer the program may have acted on, a busy route is waited for in
/// the relay, as a slow answer. A time that is too far off is told at once.
#[tokio::test]
async fn a_busy_route_after_an_answer_is_waited_for_in_the_relay() {
    use crate::budget::TurnBudget;
    let stub = Stub::serve(|call| async move {
        let again = match call {
            1 | 4 => return (StatusCode::OK, CHAT_OK).into_response(),
            2 | 3 => "1",
            _ => "3600",
        };
        let mut res = (StatusCode::TOO_MANY_REQUESTS, "{}").into_response();
        res.headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static(again));
        res
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    assert!(!budget.answered());
    assert!(drain(server.post("chat/completions", false))
        .await
        .contains("served"));
    assert!(budget.answered());
    let start = std::time::Instant::now();
    assert!(drain(server.post("chat/completions", false))
        .await
        .contains("served"));
    assert!(
        start.elapsed() >= std::time::Duration::from_secs(2),
        "both waits"
    );
    assert_eq!(stub.calls().len(), 4);
    let start = std::time::Instant::now();
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(start.elapsed() < std::time::Duration::from_secs(60));
    assert!(budget.busy().is_some());
}

/// 429 with Retry-After: 1 for 300 seconds of a clock the test holds: after
/// an answer the relay waits it out one second at a time and answers a
/// controlled 429 at the end. The unnamed pause is never used here, so it
/// must never double (it used to double every retry and panicked at the
/// 61st: 10s times 2 to the 61st overflows).
#[tokio::test]
async fn a_named_one_second_busy_waits_300_held_seconds_without_a_panic() {
    use crate::budget::TurnBudget;
    let stub = Stub::serve(|call| async move {
        if call == 1 {
            return (StatusCode::OK, CHAT_OK).into_response();
        }
        let mut res = (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"slow down"}}"#,
        )
            .into_response();
        res.headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static("1"));
        res
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    assert!(drain(server.post("chat/completions", false))
        .await
        .contains("served"));
    assert!(budget.answered());
    // The request runs beside the test; the test holds its clock, paced to
    // the relay's parks: one 500 ms advance per park, exactly the relay's
    // chunk, so the clock never runs ahead of the waiter.
    let clock = server.state().busy_clock.hold();
    let task = tokio::spawn(server.post("chat/completions", false).send());
    let paced = async {
        let mut epoch = clock.park_epoch();
        loop {
            if task.is_finished() {
                break;
            }
            while !task.is_finished() && clock.park_epoch() == epoch {
                tokio::task::yield_now().await;
            }
            if task.is_finished() {
                break;
            }
            epoch = clock.park_epoch();
            clock.advance(std::time::Duration::from_millis(500));
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), paced)
        .await
        .expect("the relay keeps parking until its budget is out");
    let response = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("the turn ends within its 300 held seconds")
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["retry-after"], "1");
    assert_eq!(
        clock.elapsed(),
        std::time::Duration::from_secs(300),
        "the whole budget was waited out"
    );
    assert_eq!(stub.calls().len(), 2, "asked once, then held");
    let busy = budget.busy().expect("still a controlled hold");
    assert_eq!(busy.named, Some(1));
    assert!(!busy.unnamed);
}

/// A key at every place around the cut of a long text, split over two fields,
/// or cut by the end of the body: no piece of it of 8 characters goes on.
#[tokio::test]
async fn no_piece_of_a_key_is_passed_on_wherever_the_text_is_cut() {
    const KEY: &str = "made-up-secret-0123456789";
    let bodies: Vec<String> = (3_990 - KEY.len()..=4_010)
        .map(|at| format!("{}{KEY} and more", "x".repeat(at)))
        .map(|text| serde_json::json!({"error": {"message": text, "type": text}}).to_string())
        .chain((1..KEY.len()).flat_map(|at| {
            let (head, tail) = KEY.split_at(at);
            [
                serde_json::json!({"error": {"message": format!("your key {head}"), "type": tail}})
                    .to_string(),
                format!("{{\"error\":{{\"message\":\"your key {head}"),
            ]
        }))
        .collect();
    let count = bodies.len();
    // Passed on as they are, then as one entry's failure in the relay's words.
    for status in [StatusCode::BAD_REQUEST, StatusCode::INTERNAL_SERVER_ERROR] {
        let bodies = bodies.clone();
        let stub = Stub::serve(move |call| {
            std::future::ready((status, bodies[call - 1].clone()).into_response())
        })
        .await;
        let mut one = config(&[&stub]);
        one.providers[0].api_key = KEY.to_owned().into();
        one.server.circuit_failure_threshold = u32::MAX;
        let server = Server::new(one).await;
        for at in 0..count {
            let response = server.post("chat/completions", false).send().await.unwrap();
            let body = response.text().await.unwrap();
            assert!(body.contains("error"), "{status} body {at}: {body}");
            for piece in KEY.as_bytes().windows(8) {
                let piece = std::str::from_utf8(piece).unwrap();
                assert!(
                    !body.contains(piece),
                    "{status} body {at}: {piece} in {body}"
                );
            }
        }
    }
}

/// The Anthropic path fails over on an unknown model too, instead of
/// passing the 404 straight back without trying the next entry.
#[tokio::test]
async fn route_anthropic_404_fails_over_to_next_entry() {
    let anthropic_ok = r#"{"id":"m","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"served"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":4}}"#;
    let missing = Stub::fixed((
        StatusCode::NOT_FOUND,
        r#"{"type":"error","error":{"type":"not_found_error","message":"model: no-such-model"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, anthropic_ok)).await;
    let mut text = String::from(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n",
    );
    for (i, stub) in [&missing, &good].iter().enumerate() {
        text.push_str(&format!(
            "[[providers]]\nname='p{i}'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n",
            stub.addr
        ));
    }
    text.push_str(
        "[virtual_models]\nroute=[{provider='p0',model='m'},{provider='p1',model='m'}]\n",
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let response = server
        .req(Method::POST, "messages")
        .json(&serde_json::json!({"model":"route","max_tokens":9,"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.unwrap();
    assert!(body.contains("served"), "{body}");
    assert_eq!(missing.calls().len(), 1);
    // The entry's own circuit took the failure, not the provider scope.
    let provider = &server.state().providers[0];
    assert_eq!(*provider.consecutive_failures.read().await, 0);
}

/// `store` is stripped per attempt for an upstream whose compat flag
/// refuses it, and left alone everywhere else: the strict entry's body
/// has no `store`, and the failover entry receives `store: false`.
#[tokio::test]
async fn route_store_is_stripped_only_where_refused() {
    let strict = BodyStub::failing().await;
    let plain = BodyStub::ok().await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n\
         [[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\n\
         [providers.compat]\nsupports_store=false\n\
         [[providers]]\nname='p1'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\n\
         [virtual_models]\nroute=[{{provider='p0',model='m'}},{{provider='p1',model='m'}}]\n",
        strict.addr, plain.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let payload = serde_json::json!({
        "model": "route",
        "store": false,
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 9,
    });
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = strict.bodies();
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].contains("store"), "{}", seen[0]);
    let plain_seen = plain.bodies();
    assert_eq!(plain_seen.len(), 1);
    let sent: serde_json::Value = serde_json::from_str(&plain_seen[0]).unwrap();
    assert_eq!(
        sent.get("store"),
        Some(&serde_json::Value::Bool(false)),
        "{}",
        plain_seen[0]
    );
}

/// The launch learns which entry served what: per-entry requests and
/// tokens, in the order each entry first served.
#[tokio::test]
async fn route_budget_reports_per_entry_served_totals() {
    use crate::budget::{DayLedger, TurnBudget};
    struct Open;
    impl DayLedger for Open {
        fn take(&self, _need: u64, want: u64) -> u64 {
            want
        }
        fn correct(&self, _delta: i64) {}
        fn limit(&self) -> Option<u64> {
            Some(u64::MAX)
        }
    }
    let flaky = Stub::serve(|call| async move {
        if call == 1 {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"error":{"message":"boom"}}"#,
            )
                .into_response()
        } else {
            (StatusCode::OK, CHAT_OK).into_response()
        }
    })
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&flaky, &good])).await;
    let budget = Arc::new(TurnBudget::new(u64::MAX, Arc::new(Open)));
    server.handle.set_budget(budget.clone());
    // First via p1 (p0 failed over), then both serve directly.
    drain(server.post("chat/completions", false)).await;
    drain(server.post("chat/completions", false)).await;
    let totals = budget.provider_totals();
    assert_eq!(totals.len(), 2);
    // p0 failed once without a report: the input it was sent stays counted, as
    // an estimate, beside what it reported when it served.
    assert_eq!(totals[0].0, ("p0".to_string(), "m".to_string()));
    assert_eq!(totals[0].1.sums.requests, 1);
    assert!(totals[0].1.sums.estimated > 0);
    assert_eq!(
        totals[0].1.sums.input,
        100 + totals[0].1.sums.estimated,
        "{totals:?}"
    );
    assert_eq!(totals[1].0, ("p1".to_string(), "m".to_string()));
    assert_eq!(totals[1].1.sums.requests, 1);
    assert_eq!(totals[1].1.sums.input, 100);
    assert_eq!(totals[1].1.sums.output, 20);
    let summed = budget.totals();
    assert_eq!(summed.requests, 2);
    assert_eq!(summed.input, 200 + totals[0].1.sums.estimated);
    assert_eq!(summed.output, 40);
}

/// Health transitions reach the launch's sink: a rate-limit wait, then
/// well again. Steady successes send nothing.
#[tokio::test]
async fn route_health_sink_notes_wait_and_recovery() {
    use crate::state::{EntryHealth, EntryState, HealthSink};
    /// One noted transition: provider, model, state, waiting-until.
    type Note = (String, Option<String>, EntryState, Option<u64>);
    #[derive(Debug, Default)]
    struct Notes {
        inner: Mutex<Vec<Note>>,
    }
    impl HealthSink for Notes {
        fn note(&self, provider: &str, model: Option<&str>, health: EntryHealth) {
            self.inner.lock().unwrap().push((
                provider.to_string(),
                model.map(str::to_string),
                health.state,
                health.until_unix,
            ));
        }
    }
    let limited = Stub::serve(|call| async move {
        if call == 1 {
            (
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":{"message":"slow down"}}"#,
            )
                .into_response()
        } else {
            (StatusCode::OK, CHAT_OK).into_response()
        }
    })
    .await;
    let notes = Arc::new(Notes::default());
    let mut cfg = config(&[&limited]);
    cfg.server.rate_limit_fallback_secs = 0;
    let server = Server::new(cfg).await;
    server.handle.set_health_sink(notes.clone());
    // One 429 (the entry waits), then success again, then steady success.
    let first = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    drain(server.post("chat/completions", false)).await;
    drain(server.post("chat/completions", false)).await;
    let seen = notes.inner.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].0, "p0");
    assert_eq!(seen[0].1.as_deref(), Some("m"));
    assert_eq!(seen[0].2, EntryState::Waiting);
    assert!(seen[0].3.is_some());
    assert_eq!(seen[1].2, EntryState::Well);
    assert_eq!(seen[1].3, None);
}

fn body_config(stub: &BodyStub) -> Config {
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
        stub.addr
    );
    toml::from_str(&text).unwrap()
}

struct OpenDay;
impl crate::budget::DayLedger for OpenDay {
    fn take(&self, _need: u64, want: u64) -> u64 {
        want
    }
    fn correct(&self, _delta: i64) {}
    fn limit(&self) -> Option<u64> {
        Some(u64::MAX)
    }
}

#[tokio::test]
async fn money_multi_field_output_fields_all_capped() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(100, Arc::new(OpenDay)));
    server.handle.set_budget(budget);
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_completion_tokens":1,"max_tokens":100000}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = stub.bodies();
    assert_eq!(seen.len(), 1);
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    // One number, in the one field the format has: the smallest alias
    // the agent named (1), capped, and no other alias is sent.
    assert_eq!(sent["max_tokens"].as_u64().unwrap(), 1, "{seen:?}");
    assert!(sent.get("max_completion_tokens").is_none(), "{seen:?}");
    assert!(sent.get("max_output_tokens").is_none(), "{seen:?}");
}

#[tokio::test]
async fn money_anthropic_402_fails_over() {
    let anthropic_ok = r#"{"id":"m","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"served"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":4}}"#;
    let spent = Stub::fixed((
        StatusCode::PAYMENT_REQUIRED,
        r#"{"type":"error","error":{"type":"api_error","message":"quota spent"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, anthropic_ok)).await;
    let mut text = String::from(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n",
    );
    for (i, stub) in [&spent, &good].iter().enumerate() {
        text.push_str(&format!(
            "[[providers]]\nname='p{i}'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n",
            stub.addr
        ));
    }
    text.push_str(
        "[virtual_models]\nroute=[{provider='p0',model='m'},{provider='p1',model='m'}]\n",
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let response = server
        .req(Method::POST, "messages")
        .json(&serde_json::json!({"model":"route","max_tokens":9,"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "402 passed through without failover"
    );
    assert_eq!(good.calls().len(), 1);
}

#[tokio::test]
async fn money_silent_200_counts_estimated_not_refunded() {
    use crate::budget::TurnBudget;
    let silent = Stub::fixed((StatusCode::OK, r#"{"id":"c","choices":[],"usage":{}}"#)).await;
    let server = Server::new(config(&[&silent])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("choices"), "{body}");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1, "silent whole answer must count once");
    assert!(
        totals.input > 0,
        "estimated input must be counted, got {totals:?}"
    );
}

#[tokio::test]
async fn money_unauth_request_gets_401_and_does_not_trip_limit() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut cfg = config(&[&stub]);
    cfg.server.api_keys = vec!["secret-token".to_string().into()];
    let server = Server::new(cfg).await;
    let budget = Arc::new(TurnBudget::new(5, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello hello hello"}],"max_tokens":100000}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        budget.limit_reached().is_none(),
        "unauth request tripped the limit"
    );
    assert_eq!(stub.calls().len(), 0);
}

#[tokio::test]
async fn money_unknown_costly_field_refused_by_name() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget);
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"background":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let text = response.text().await.unwrap();
    assert!(text.contains("background"), "{text}");
    assert_eq!(stub.bodies().len(), 0);
}

#[tokio::test]
async fn money_get_state_endpoint_closed_under_limit() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget);
    let response = server
        .req(Method::GET, "responses/some-id")
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "GET state endpoint stayed open under a limit"
    );
    assert_eq!(stub.calls().len(), 0);
}

#[derive(Default)]
struct CountingDay {
    net: Mutex<i64>,
}
impl crate::budget::DayLedger for CountingDay {
    fn take(&self, _need: u64, want: u64) -> u64 {
        *self.net.lock().unwrap() += i64::try_from(want).unwrap_or(i64::MAX);
        want
    }
    fn correct(&self, delta: i64) {
        *self.net.lock().unwrap() += delta;
    }
    fn limit(&self) -> Option<u64> {
        Some(u64::MAX)
    }
}

/// A model known to cost nothing (`cost_per_mtok = 0`) has no limit of
/// wefton: even with a tiny turn limit it serves, and the books record
/// what it used without charging the turn or the day.
#[tokio::test]
async fn money_free_model_has_no_wefton_limit() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\ncost_per_mtok=0.0\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
        stub.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(5, day.clone()));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert!(budget.limit_reached().is_none());
    assert_eq!(*day.net.lock().unwrap(), 0, "a free model charged the day");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!((totals.input, totals.output), (100, 20));
}

/// A few dozen requests at once, some of them trying to spend past the
/// limit with shadow output fields: what the provider counted (its own
/// report, 15 a request) is never more than what the books say, and
/// the day never goes over the limit.
#[tokio::test]
async fn money_many_requests_never_outspend_the_books() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok_with(
        r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#,
    )
    .await;
    let server = Server::new(body_config(&stub)).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(1_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let addr = server.handle.local_addr();
    let mut joins = Vec::new();
    for i in 0..60u32 {
        let client = reqwest::Client::new();
        let shadow = i % 3 == 0;
        joins.push(tokio::spawn(async move {
            let payload = if shadow {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_completion_tokens":1,"max_tokens":100000})
            } else {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9})
            };
            client
                .post(format!("http://{addr}/v1/chat/completions"))
                .json(&payload)
                .send()
                .await
                .unwrap()
                .status()
        }));
    }
    let mut served = 0u64;
    let mut refused = 0u64;
    for join in joins {
        match join.await.unwrap() {
            StatusCode::OK => served += 1,
            StatusCode::FORBIDDEN => refused += 1,
            other => panic!("unexpected status {other}"),
        }
    }
    assert!(
        served > 0 && refused > 0,
        "served={served} refused={refused}"
    );
    // The stub never saw an uncapped output field.
    for body in stub.bodies() {
        let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(sent["max_tokens"].as_u64().unwrap() <= 100, "{body}");
    }
    // The provider counted 15 a served request; the books say the same,
    // and the day stayed within the limit: admissions reserve the
    // estimate plus the capped ceiling, so a provider that reports at
    // or under what was reserved can never push the books past it.
    let totals = budget.totals();
    assert_eq!(totals.requests, served);
    assert_eq!(totals.input + totals.output, served * 15);
    let day_net = *day.net.lock().unwrap();
    assert_eq!(day_net, i64::try_from(served * 15).unwrap());
    assert!(day_net <= 1_000, "day went to {day_net}");
}

/// One configuration type, one spelling: writing the compat flag with
/// the other spelling is refused as an unknown key, never ignored.
#[test]
fn money_config_unknown_compat_key_is_refused_not_ignored() {
    let text = "[server]\nhost='127.0.0.1'\nport=0\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://127.0.0.1:9/v1/'\napi_key='k'\nmodels=['m']\n[providers.compat]\nsupportsStore=false\n[virtual_models]\nroute=[{provider='p0',model='m'}]\n";
    assert!(toml::from_str::<Config>(text).is_err());
    let text = text.replace("supportsStore", "supports_store");
    let cfg: Config = toml::from_str(&text).unwrap();
    assert_eq!(
        cfg.providers[0]
            .compat
            .as_ref()
            .and_then(|c| c.supports_store),
        Some(false)
    );
}

// ---- What the limits must hold against ----

#[tokio::test]
async fn money_cross_field_chat_is_capped_in_one_field() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let server = Server::new(body_config(&stub)).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    let response = server.req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_output_tokens":1}))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = stub.bodies();
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(sent["max_tokens"].as_u64().unwrap(), 1, "{seen:?}");
    assert!(sent.get("max_output_tokens").is_none(), "{seen:?}");
}

#[tokio::test]
async fn money_translated_anthropic_does_not_inject_over_limit() {
    use crate::budget::TurnBudget;
    let anthropic_ok = r#"{"id":"m","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"served"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":4}}"#;
    let stub = BodyStub::ok_with(anthropic_ok).await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
        stub.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(50, Arc::new(OpenDay))));
    let response = server.req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_output_tokens":1}))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = stub.bodies();
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(
        sent["max_tokens"].as_u64().unwrap(),
        1,
        "translated anthropic over limit: {seen:?}"
    );
}

#[tokio::test]
async fn money_responses_cross_field_is_capped() {
    use crate::budget::TurnBudget;
    // A response object: a 200 that is no answer of the route's API
    // becomes our fault instead of passing through.
    let stub = BodyStub::ok_with(RESPONSES_OK).await;
    let server = Server::new(body_config(&stub)).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    let response = server
        .req(Method::POST, "responses")
        .json(&serde_json::json!({"model":"route","input":"hi","max_tokens":1}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = stub.bodies();
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(sent["max_output_tokens"].as_u64().unwrap(), 1, "{seen:?}");
    assert!(sent.get("max_tokens").is_none(), "{seen:?}");
}

#[tokio::test]
async fn money_mixed_paid_then_free_keeps_paid_tokens() {
    use crate::budget::TurnBudget;
    let paid = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"},"usage":{"prompt_tokens":400,"completion_tokens":100}}"#,
    ))
    .await;
    let free = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut cfg = config(&[&paid, &free]);
    cfg.providers[1].cost_per_mtok = Some(0.0);
    let server = Server::new(cfg).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(
        *day.net.lock().unwrap(),
        500,
        "paid attempt was refunded by the free success"
    );
    assert_eq!(budget.totals().requests, 1);
}

#[tokio::test]
async fn money_allowlist_refuses_hosted_tools_and_fields() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok().await;
    let server = Server::new(body_config(&stub)).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    for payload in [
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"web_search_options":{}}),
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"tools":[{"type":"web_search_20250305","name":"web_search"}]}),
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"n":2}),
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"stream":true,"stream_options":null}),
    ] {
        let response = server
            .req(Method::POST, "chat/completions")
            .json(&payload)
            .send()
            .await
            .unwrap();
        let stream_case = payload.get("stream").is_some();
        if stream_case {
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "stream_options null must still ask for usage"
            );
        } else {
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{payload}");
            let text = response.text().await.unwrap();
            assert!(
                text.contains("not allowed")
                    || text.contains("不允許")
                    || text.contains("must be 1"),
                "{text}"
            );
        }
    }
    // Only the stream case reached the provider, asking for usage.
    let seen = stub.bodies();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let sent: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(sent["stream_options"]["include_usage"], true, "{seen:?}");
}

#[tokio::test]
async fn money_stream_without_sse_content_type_still_counts() {
    use crate::budget::TurnBudget;
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\ndata: [DONE]\n\n";
    let stub = Stub::fixed(sse).await; // String reply: text/plain, not event-stream
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", true)).await;
    assert!(body.contains("hi"), "{body}");
    let totals = budget.totals();
    assert_eq!(
        totals.requests, 1,
        "stream without SSE content-type dropped usage: {totals:?}"
    );
    assert_eq!((totals.input, totals.output), (10, 5));
}

#[tokio::test]
async fn money_order_auth_before_guard_and_size() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut cfg = config(&[&stub]);
    cfg.server.api_keys = vec!["secret-token".to_string().into()];
    let server = Server::new(cfg).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    let response = server
        .req(Method::GET, "responses/some-id")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(response.headers().contains_key("x-request-id"));
    let big = "x".repeat(3 * 1024 * 1024);
    let response = server.req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":big}],"max_tokens":9}))
        .send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "oversized unauth must be 401, not 413"
    );
}

#[tokio::test]
async fn money_openai_cached_tokens_counted() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok_with(r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":20,"prompt_tokens_details":{"cached_tokens":80}}}"#).await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    drain(server.post("chat/completions", false)).await;
    assert_eq!(
        budget.totals().cache_read,
        Some(80),
        "{:?}",
        budget.totals()
    );
}

#[tokio::test]
async fn money_large_200_keeps_reported_usage() {
    use crate::budget::TurnBudget;
    let pad = "x".repeat(100_000);
    let reply = format!(
        r#"{{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{{"index":0,"message":{{"role":"assistant","content":"served"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":5000,"completion_tokens":2000}},"pad":"{pad}"}}"#
    );
    let stub = BodyStub::ok_with(Box::leak(reply.into_boxed_str())).await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(1_000_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    drain(server.post("chat/completions", false)).await;
    let totals = budget.totals();
    assert_eq!(
        (totals.input, totals.output, totals.estimated),
        (5000, 2000, 0),
        "{totals:?}"
    );
}

#[tokio::test]
async fn money_nonstream_200_masks_provider_key() {
    let stub = BodyStub::ok_with(r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"echo dummy"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":2}}"#).await;
    let server = Server::new(body_config(&stub)).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(
        !body.contains("dummy"),
        "provider key leaked in 200 body: {body}"
    );
}

#[tokio::test]
async fn money_split_stream_masks_provider_key() {
    use axum::body::Body;
    use futures_util::stream;
    let stub = Stub::serve(move |_| {
        let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::from(
                "data: {\"choices\":[{\"delta\":{\"content\":\"dum",
            )),
            Ok(Bytes::from("my\"}}]}\n\ndata: [DONE]\n\n")),
        ];
        std::future::ready(Response::new(Body::from_stream(stream::iter(chunks))))
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let body = drain(server.post("chat/completions", true)).await;
    assert!(
        !body.contains("dummy"),
        "provider key leaked across split chunks: {body}"
    );
}

/// Hundreds of mixed random requests over a paid and a free entry:
/// failover, real SSE, cut streams, refusals, clients going away. Both
/// stubs count their own serves, and every counted request was served by a
/// stub. The day passes its limit by one answer at most: the last request
/// before the limit is allowed only what is left, these stubs answer with 120
/// tokens whatever is allowed, and what was used is counted. Seed printed on
/// failure.
#[tokio::test]
async fn money_random_mixed_requests_never_outspend() {
    use crate::budget::TurnBudget;
    let seed: u64 = 0x5eed_2026;
    wefton_foundation::println_clean!("seed={seed}");
    let mut rng = seed;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    const SSE_USAGE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\ndata: [DONE]\n\n";
    const SSE_SILENT: &str =
        "data: {\"choices\":[{\"delta\":{\"content\":\"quiet\"}}]}\n\ndata: [DONE]\n\n";
    const SSE_CUT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n";
    let paid_serves = Arc::new(Mutex::new(0u64));
    let paid_counted = paid_serves.clone();
    let paid = Stub::serve(move |call| {
        let paid_counted = paid_counted.clone();
        async move {
            match call % 7 {
                0 => (StatusCode::INTERNAL_SERVER_ERROR, r#"{"error":{"message":"boom"},"usage":{"prompt_tokens":4,"completion_tokens":1}}"#).into_response(),
                1 => (StatusCode::TOO_MANY_REQUESTS, r#"{"error":{"message":"slow"}}"#).into_response(),
                3 => { *paid_counted.lock().unwrap() += 1; (StatusCode::OK, SSE_USAGE).into_response() }
                4 => {
                    *paid_counted.lock().unwrap() += 1;
                    // Cut in the middle: 200 headers, then the answer
                    // ends with no terminal event.
                    use axum::body::Body;
                    use futures_util::stream;
                    let chunks: Vec<Result<Bytes, std::io::Error>> =
                        vec![Ok(Bytes::from(SSE_CUT))];
                    Response::new(Body::from_stream(stream::iter(chunks)))
                }
                5 => { *paid_counted.lock().unwrap() += 1; (StatusCode::OK, SSE_SILENT).into_response() }
                6 => (StatusCode::TEMPORARY_REDIRECT, "").into_response(),
                _ => { *paid_counted.lock().unwrap() += 1; (StatusCode::OK, CHAT_OK).into_response() }
            }
        }
    }).await;
    let free_serves = Arc::new(Mutex::new(0u64));
    let free_counted = free_serves.clone();
    let free = Stub::serve(move |_| {
        let free_counted = free_counted.clone();
        async move {
            *free_counted.lock().unwrap() += 1;
            (StatusCode::OK, CHAT_OK).into_response()
        }
    })
    .await;
    let mut cfg = config(&[&paid, &free]);
    cfg.providers[1].cost_per_mtok = Some(0.0);
    // No rate-limit hold: every request considers the paid entry, so all
    // seven paid behaviors engage.
    cfg.server.rate_limit_fallback_secs = 0;
    let server = Server::new(cfg).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(20_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let addr = server.handle.local_addr();
    let mut ok = 0u64;
    for i in 0..300u32 {
        let r = next();
        // Every ceiling asked (200, or the 8192 default) covers what the
        // stubs report (at most 120) and what a silent stream estimates;
        // only the last grant before the limit can be smaller.
        let payload = match r % 6 {
            0 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":200,"stream":false})
            }
            1 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":200,"stream":true})
            }
            2 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"stream":false})
            }
            3 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":200,"bogus_costly_field":true})
            }
            4 => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_completion_tokens":200,"max_tokens":100000})
            }
            _ => {
                serde_json::json!({"model":"route","messages":[{"role":"user","content":"a longer line of text for a bigger estimate"}],"max_tokens":200})
            }
        };
        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://{addr}/v1/chat/completions"))
            .json(&payload)
            .send();
        // Some clients go away at once: the reservation still settles
        // exactly once, from the facts it has — a cancelled request is
        // a normal end, never a leak and never twice.
        let status = if r % 7 == 0 {
            let _ = tokio::time::timeout(std::time::Duration::from_millis(1), request).await;
            continue;
        } else {
            let resp = request.await.unwrap();
            let s = resp.status();
            let _ = resp.text().await;
            s
        };
        match status {
            StatusCode::OK => ok += 1,
            StatusCode::BAD_REQUEST | StatusCode::BAD_GATEWAY | StatusCode::FORBIDDEN => {}
            other => panic!("seed={seed} i={i} unexpected {other}"),
        }
    }
    // Let stream workers settle.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let totals = budget.totals();
    let day_net = *day.net.lock().unwrap();
    let paid_serves = *paid_serves.lock().unwrap();
    let free_serves = *free_serves.lock().unwrap();
    let serves = paid_serves + free_serves;
    assert!(serves > 0, "seed={seed} no stub served at all");
    assert!(paid_serves > 0, "seed={seed} paid entry never served");
    assert!(free_serves > 0, "seed={seed} free entry never served");
    assert!(
        day_net <= 20_000 + 120,
        "seed={seed} day over limit: {day_net} paid={paid_serves} free={free_serves}"
    );
    assert!(
        totals.requests <= ok,
        "seed={seed} counted more served than ok: {totals:?} ok={ok}"
    );
    assert!(
        ok <= serves,
        "seed={seed} more ok than stub serves: ok={ok} serves={serves}"
    );
    assert!(
        totals.requests <= serves,
        "seed={seed} counted a request no stub served: {totals:?} serves={serves}"
    );
    // The books hold paid truth plus free truth (120 a free serve); the
    // day holds paid truth plus kept estimates. Neither outspends.
    assert!(
        totals.input + totals.output <= day_net.max(0) as u64 + 120 * free_serves,
        "seed={seed} books beyond day and free: {totals:?} day={day_net} free={free_serves}"
    );
}

// ---- Streams, refusals and failover ----

/// Ordinary code words in a stream pass through byte for byte.
/// The gateway holds keys, not patterns: `token = "..."` is the agent's
/// own work and must reach it unchanged.
#[tokio::test]
async fn money_code_words_pass_through_byte_identical() {
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"let token = \\\"abc\\\"; password = \\\"x\\\"\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"api_key = 1; secret = 2; authorization: none\"}}]}\n\ndata: [DONE]\n\n";
    assert!(!sse.contains("dummy"));
    let stub = Stub::fixed(sse).await;
    let server = Server::new(config(&[&stub])).await;
    let body = drain(server.post("chat/completions", true)).await;
    assert_eq!(body, sse, "masking changed the agent's own bytes");
}

/// A multi-byte character split across two chunks passes through
/// byte for byte: no per-chunk UTF-8 decoding, no replacement character.
#[tokio::test]
async fn money_split_chinese_passes_through_byte_identical() {
    use axum::body::Body;
    use futures_util::stream;
    let full =
        "data: {\"choices\":[{\"delta\":{\"content\":\"繁體中文測試\"}}]}\n\ndata: [DONE]\n\n";
    assert!(!full.contains("dummy"));
    // Cut inside the three bytes of U+9AD4 (體).
    let cut = full.find("體").unwrap() + 1;
    assert!(!full.is_char_boundary(cut));
    let (first, second) = full.as_bytes().split_at(cut);
    let stub = Stub::serve(move |_| {
        let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::copy_from_slice(first)),
            Ok(Bytes::copy_from_slice(second)),
        ];
        std::future::ready(Response::new(Body::from_stream(stream::iter(chunks))))
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let body = drain(server.post("chat/completions", true)).await;
    assert_eq!(body, full, "masking corrupted split UTF-8");
}

/// A provider key split across chunks is still masked, and every
/// other byte (code words, Chinese) passes through unchanged.
#[tokio::test]
async fn money_split_key_masked_rest_identical() {
    use axum::body::Body;
    use futures_util::stream;
    let full = "data: {\"choices\":[{\"delta\":{\"content\":\"let token = \\\"abc\\\" 好 dummy 結束\"}}]}\n\ndata: [DONE]\n\n";
    let cut = full.find("dummy").unwrap() + 3;
    let (first, second) = full.as_bytes().split_at(cut);
    let stub = Stub::serve(move |_| {
        let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::copy_from_slice(first)),
            Ok(Bytes::copy_from_slice(second)),
        ];
        std::future::ready(Response::new(Body::from_stream(stream::iter(chunks))))
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let body = drain(server.post("chat/completions", true)).await;
    assert!(
        !body.contains("dummy"),
        "provider key leaked across split chunks: {body}"
    );
    assert_eq!(
        body,
        full.replace("dummy", "***"),
        "masking changed bytes other than the key"
    );
}

/// A day ledger with nothing left: takes nothing, so the provider's day
/// is spent from the first request.
struct SpentDay(u64);
impl crate::budget::DayLedger for SpentDay {
    fn take(&self, _need: u64, _want: u64) -> u64 {
        0
    }
    fn correct(&self, _delta: i64) {}
    fn limit(&self) -> Option<u64> {
        Some(self.0)
    }
}

/// Every entry out by its provider's day limit is one refusal:
/// 403 token_limit_reached naming the limit, its number and the command
/// that raises it — never a 502, and the limit counts as reached.
#[tokio::test]
async fn money_provider_day_exhausted_returns_403_not_502() {
    use crate::budget::TurnBudget;
    use std::collections::HashMap;
    let p0 = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let p1 = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&p0, &p1])).await;
    let days: HashMap<String, Arc<dyn crate::budget::DayLedger>> = [
        ("p0".to_string(), Arc::new(SpentDay(2000)) as _),
        ("p1".to_string(), Arc::new(SpentDay(2000)) as _),
    ]
    .into_iter()
    .collect();
    let budget = Arc::new(TurnBudget::new_with_provider_days(
        100_000,
        Arc::new(OpenDay),
        days,
    ));
    server.handle.set_budget(budget.clone());
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "provider day exhausted must refuse, not fail over to nothing"
    );
    let text = response.text().await.unwrap();
    assert!(text.contains("token_limit_reached"), "{text}");
    assert!(text.contains("p0"), "refusal names no provider: {text}");
    assert!(text.contains("2000"), "refusal names no number: {text}");
    assert!(
        text.contains("api-route route-limits"),
        "refusal names no raising command: {text}"
    );
    assert!(text.contains("上限"), "refusal has no Chinese text: {text}");
    assert!(budget.limit_reached().is_some());
    assert!(p0.calls().is_empty() && p1.calls().is_empty());
}

/// A paid entry out by the turn limit with a free entry serving:
/// the answer is served, so no limit is reached.
#[tokio::test]
async fn money_free_fallback_serves_without_limit_reached() {
    use crate::budget::TurnBudget;
    let paid = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let free = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut cfg = config(&[&paid, &free]);
    cfg.providers[1].cost_per_mtok = Some(0.0);
    let server = Server::new(cfg).await;
    // The estimate alone (~30) does not fit: the paid entry is out.
    let budget = Arc::new(TurnBudget::new(5, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.unwrap();
    assert!(body.contains("served"), "{body}");
    assert!(paid.calls().is_empty(), "a refused entry was sent");
    assert_eq!(free.calls().len(), 1);
    assert!(
        budget.limit_reached().is_none(),
        "free fallback served 200 OK, yet limit_reached is true"
    );
}

/// A 429 without usage costs nothing: the next entry still has its
/// room, with a day budget that fits exactly one full reservation.
#[tokio::test]
async fn money_429_failover_costs_nothing_and_serves() {
    use crate::budget::TurnBudget;
    let limited = Stub::fixed((
        StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"slow down"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&limited, &good])).await;
    // No output field: the default ceiling is reserved. The day fits one
    // such reservation but not two.
    let payload =
        serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}]});
    let body = serde_json::to_vec(&payload).unwrap();
    let est = body.len() as u64 / 3;
    let day = Arc::new(CappedDay::new(est + crate::budget::DEFAULT_OUTPUT + 8));
    let budget = Arc::new(TurnBudget::new(u64::MAX, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "429 failover leaked its reservation and blocked the fallback"
    );
    assert_eq!(good.calls().len(), 1);
    assert_eq!(
        *day.net.lock().unwrap(),
        120,
        "the refused attempt charged the day"
    );
}

/// The day holds exactly what the serving entry reported: a 429
/// without usage leaves no tokens behind.
#[tokio::test]
async fn money_429_failover_day_count_matches_served_only() {
    use crate::budget::TurnBudget;
    let limited = Stub::fixed((
        StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":{"message":"slow down"}}"#,
    ))
    .await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&limited, &good])).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert_eq!(
        *day.net.lock().unwrap(),
        120,
        "429 failover leaked its reservation into the day ledger"
    );
}

/// A 307 redirect is never followed and never passed on: the next
/// entry serves instead.
#[tokio::test]
async fn money_307_fails_over_to_next_entry() {
    let redir = Stub::fixed((StatusCode::TEMPORARY_REDIRECT, "")).await;
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&redir, &good])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "307 redirect passed through instead of failing over"
    );
    let body = response.text().await.unwrap();
    assert!(body.contains("served"), "{body}");
    assert_eq!(good.calls().len(), 1);
}

/// A lone 307 with no entry left is a 502, never a bare redirect.
#[tokio::test]
async fn money_lone_307_is_502_not_passthrough() {
    let redir = Stub::fixed((StatusCode::TEMPORARY_REDIRECT, "")).await;
    let server = Server::new(config(&[&redir])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::BAD_GATEWAY,
        "lone 307 passed through instead of failing closed"
    );
}

/// Some entries out by a limit and others failed: the 502 names the
/// failure and the limit too, and no limit counts as reached.
#[tokio::test]
async fn money_mixed_limit_and_failure_names_both() {
    use crate::budget::TurnBudget;
    use std::collections::HashMap;
    let skipped = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let broken = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"}}"#,
    ))
    .await;
    let server = Server::new(config(&[&skipped, &broken])).await;
    let days: HashMap<String, Arc<dyn crate::budget::DayLedger>> =
        [("p0".to_string(), Arc::new(SpentDay(2000)) as _)]
            .into_iter()
            .collect();
    let budget = Arc::new(TurnBudget::new_with_provider_days(
        100_000,
        Arc::new(OpenDay),
        days,
    ));
    server.handle.set_budget(budget.clone());
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("the provider had an internal server error"),
        "failure not named: {text}"
    );
    assert!(text.contains("p0"), "limit not named: {text}");
    assert!(
        text.contains("api-route route-limits"),
        "raising command not named: {text}"
    );
    assert!(
        budget.limit_reached().is_none(),
        "a 502 answer must not trip limit_reached"
    );
    assert!(skipped.calls().is_empty(), "a refused entry was sent");
}

/// A day ledger with a real cap, for tests that fill it.
struct CappedDay {
    limit: u64,
    net: Mutex<i64>,
}
impl CappedDay {
    fn new(limit: u64) -> Self {
        Self {
            limit,
            net: Mutex::new(0),
        }
    }
}
impl crate::budget::DayLedger for CappedDay {
    fn take(&self, need: u64, want: u64) -> u64 {
        let mut net = self.net.lock().unwrap();
        let left = self.limit.saturating_sub((*net).max(0) as u64);
        let got = want.min(left);
        if got < need {
            return 0;
        }
        *net += i64::try_from(got).unwrap_or(i64::MAX);
        got
    }
    fn correct(&self, delta: i64) {
        *self.net.lock().unwrap() += delta;
    }
    fn limit(&self) -> Option<u64> {
        Some(self.limit)
    }
}

/// The estimate of a silent stream counts every forwarded byte, including
/// the tail flushed at stream end.
#[tokio::test]
async fn money_silent_stream_estimate_counts_flushed_tail() {
    use crate::budget::TurnBudget;
    let mut content = "abcdefghijklmnopqrstuvwxyz0123456789".to_string();
    let mut sse = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{content}\"}}}}]}}\n\ndata: [DONE]\n\n"
    );
    while sse.len() % 3 != 0 {
        content.push(' ');
        sse = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{content}\"}}}}]}}\n\ndata: [DONE]\n\n"
        );
    }
    assert!(!sse.contains("dummy"));
    let stub = Stub::fixed(sse.clone()).await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", true)).await;
    assert_eq!(body, sse, "masking changed the stream's bytes");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    // Any missed tail byte shows: the length is a multiple of 3.
    assert_eq!(
        totals.output,
        sse.len() as u64 / 3,
        "flushed tail missing from the estimate: {totals:?}"
    );
    assert_eq!(totals.estimated, totals.input + totals.output);
}

/// A silent stream whose last content holds
/// an unterminated quote. The estimate still counts every forwarded
/// byte, including the tail flushed at stream end.
#[tokio::test]
async fn money_silent_stream_estimate_counts_bait_tail() {
    use crate::budget::TurnBudget;
    // A chunk with no usage in it (the scanner skips it); `[DONE]` on
    // the raw bytes still ends the stream whole, with no usage anywhere.
    // The bait keeps its quote escaped, so the chunk is valid JSON.
    let mut bait = "token = \\\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".to_string();
    let mut sse = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"padpad {bait}\"}}}}]}}\n\ndata: [DONE]\n\n"
    );
    while sse.len() % 3 != 0 {
        bait.push('x');
        sse = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"padpad {bait}\"}}}}]}}\n\ndata: [DONE]\n\n"
        );
    }
    assert!(!sse.contains("dummy"));
    let stub = Stub::fixed(sse.clone()).await;
    let server = Server::new(config(&[&stub])).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay)));
    server.handle.set_budget(budget.clone());
    let body = drain(server.post("chat/completions", true)).await;
    assert_eq!(body, sse, "masking changed the stream's bytes");
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!(
        totals.output,
        sse.len() as u64 / 3,
        "flushed tail missing from the estimate: {totals:?}"
    );
}

/// Nonsense values are refused in both languages: a zero output
/// limit, a non-bool stream flag, a non-string tool type.
#[test]
fn money_typed_requests_refuse_nonsense_values() {
    use crate::budget::{RequestKind, TypedRequest};
    let chat = |v: serde_json::Value| TypedRequest::parse(RequestKind::Chat, &v);
    let err = chat(serde_json::json!({"model":"m","messages":[],"max_tokens":0})).unwrap_err();
    assert!(
        err.contains("at least 1") && err.contains("至少為 1"),
        "{err}"
    );
    let err = chat(serde_json::json!({"model":"m","messages":[],"max_tokens":9,"stream":"yes"}))
        .unwrap_err();
    assert!(
        err.contains("true or false") && err.contains("true 或 false"),
        "{err}"
    );
    let err = TypedRequest::parse(
        RequestKind::Messages,
        &serde_json::json!({"model":"m","messages":[],"max_tokens":9,"tools":[{"type":42,"name":"t"}]}),
    )
    .unwrap_err();
    assert!(err.contains("not allowed"), "{err}");
    // Sane values still parse, including a typeless named custom tool.
    assert!(
        chat(serde_json::json!({"model":"m","messages":[],"max_tokens":9,"stream":true})).is_ok()
    );
    assert!(TypedRequest::parse(
        RequestKind::Messages,
        &serde_json::json!({"model":"m","messages":[],"max_tokens":9,"tools":[{"name":"t"}]}),
    )
    .is_ok());
}

/// A usage report is charged only when it names a number. A report
/// naming no number at all is not a report: the settle looks past it
/// to the structural facts, here a complete readable 2xx, which counts
/// the estimate from the bytes received.
#[tokio::test]
async fn money_empty_usage_report_falls_back_to_estimate() {
    use crate::budget::{ReportedUsage, TurnBudget};
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    let (attempt, _, _) = budget.begin_attempt("p0", "m", 60, 40, false).unwrap();
    assert_eq!(*day.net.lock().unwrap(), 100);
    attempt.sent();
    attempt.status(200);
    attempt.answer_bytes(90);
    attempt.usage(ReportedUsage {
        input: None,
        output: None,
        cache_read: None,
        cache_write: None,
        cost: None,
    });
    attempt.complete();
    attempt.served();
    attempt.finish();
    assert_eq!(
        *day.net.lock().unwrap(),
        90,
        "an empty report must fall back to the estimate (60 + 90/3)"
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!((totals.input, totals.output), (60, 30));
    assert_eq!(totals.estimated, 90);
}

// ---- Cut, unreadable and mixed answers ----

/// A cut non-streaming 200 keeps the whole reservation.
#[tokio::test]
async fn money_cut_nonstream_200_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    // 200 headers and a first chunk go out; the break comes half a
    // second later, so the gateway is deterministically inside the
    // body read (an immediate break can surface at send time instead).
    let cut = Stub::serve(|_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            r#"{"id":"c","choices":[{"#,
        ))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-body cut"))
        });
        std::future::ready(Response::new(Body::from_stream(first.chain(cut))))
    })
    .await;
    let server = Server::new(config(&[&cut])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("p0/m failed with status 200: upstream p0 response body could not be read"),
        "{text}"
    );
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "cut non-streaming 200 body refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A translated 200 of invalid JSON keeps the whole reservation.
#[tokio::test]
async fn money_translated_200_invalid_json_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok_with("this is not json{{").await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
        stub.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "translated 200 invalid JSON refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A translated >64 KiB 200 that cannot be translated keeps
/// its reported usage (500 + 400 here), at any size of the body.
#[tokio::test]
async fn money_translated_large_200_untranslatable_keeps_usage() {
    use crate::budget::TurnBudget;
    let pad = "x".repeat(100_000);
    // Valid JSON with a real usage report, but no content the
    // translator accepts: an empty content array has no answer in it.
    let reply = format!(
        r#"{{"id":"m","type":"message","role":"assistant","model":"m","content":[],"stop_reason":"end_turn","usage":{{"input_tokens":500,"output_tokens":400}},"pad":"{pad}"}}"#
    );
    assert!(reply.len() > 64 * 1024);
    let stub = BodyStub::ok_with(Box::leak(reply.into_boxed_str())).await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
        stub.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        *day.net.lock().unwrap(),
        900,
        "translated >64KiB untranslatable 200 dropped reported usage (500+400)"
    );
    let totals = budget.totals();
    assert_eq!((totals.input, totals.output), (500, 400));
    assert_eq!(totals.requests, 0);
}

/// A limit beside an empty-body 500 is a 502, never a 403.
#[tokio::test]
async fn money_empty_body_500_with_limit_hit_returns_502_not_403() {
    use crate::budget::TurnBudget;
    use std::collections::HashMap;
    let skipped = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let broken = Stub::fixed((StatusCode::INTERNAL_SERVER_ERROR, "")).await;
    let server = Server::new(config(&[&skipped, &broken])).await;
    let days: HashMap<String, Arc<dyn crate::budget::DayLedger>> =
        [("p0".to_string(), Arc::new(SpentDay(2000)) as _)]
            .into_iter()
            .collect();
    let budget = Arc::new(TurnBudget::new_with_provider_days(
        100_000,
        Arc::new(OpenDay),
        days,
    ));
    server.handle.set_budget(budget.clone());
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::BAD_GATEWAY,
        "empty-body 500 with a limit beside it must be a 502, not a 403"
    );
    let text = response.text().await.unwrap();
    assert!(text.contains("p0/m out by limit"), "{text}");
    assert!(
        text.contains("p1/m failed with status 500: the provider had an internal server error"),
        "{text}"
    );
    assert!(
        budget.limit_reached().is_none(),
        "a 502 answer must not trip limit_reached"
    );
    assert!(skipped.calls().is_empty(), "a refused entry was sent");
}

/// A paid limit beside a free entry on 429 cooldown is a 429
/// with a Retry-After, never a 403.
#[tokio::test]
async fn money_rate_limited_free_fallback_with_limit_hit_returns_429_not_403() {
    use crate::budget::TurnBudget;
    use std::collections::HashMap;
    let paid = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let free = Stub::serve(|call| async move {
        if call == 1 {
            (
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":{"message":"slow down"}}"#,
            )
                .into_response()
        } else {
            (StatusCode::OK, CHAT_OK).into_response()
        }
    })
    .await;
    let mut cfg = config(&[&paid, &free]);
    cfg.providers[1].cost_per_mtok = Some(0.0);
    let server = Server::new(cfg).await;
    let days: HashMap<String, Arc<dyn crate::budget::DayLedger>> =
        [("p0".to_string(), Arc::new(SpentDay(2000)) as _)]
            .into_iter()
            .collect();
    let budget = Arc::new(TurnBudget::new_with_provider_days(
        100_000,
        Arc::new(OpenDay),
        days,
    ));
    server.handle.set_budget(budget.clone());
    // First request cools the free entry down with its 429.
    let first = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    // Second request: paid out by its day, free on cooldown.
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "a limit beside a cooling free entry must be a 429, not a 403"
    );
    let retry = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let text = response.text().await.unwrap();
    assert!(text.contains("p0/m out by limit"), "{text}");
    assert!(text.contains("p1/m cooling, retry in "), "{text}");
    assert!(
        text.contains(&format!("retry in {retry}s")),
        "Retry-After {retry} disagrees with the message: {text}"
    );
    assert!(
        budget.limit_reached().is_none(),
        "a 429 answer must not trip limit_reached"
    );
}

/// A client gone while the provider has not answered: nobody knows what the
/// provider did, so the whole reservation stays.
#[tokio::test]
async fn money_client_abort_on_a_slow_upstream_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (seen, hold) = (arrived.clone(), release.clone());
    let slow =
        Stub::serve(move |_| gated(seen.clone(), hold.clone(), (StatusCode::OK, CHAT_OK))).await;
    let server = Server::new(config(&[&slow])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":9});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let client = reqwest::Client::new();
    let addr = server.handle.local_addr();
    let task = tokio::spawn(async move {
        client
            .post(format!("http://{addr}/v1/chat/completions"))
            .json(&payload)
            .send()
            .await
    });
    // The stub has the request: the send went out, no status is back.
    wait(&arrived).await;
    task.abort();
    // The cancel settles the attempt, and the day keeps all it reserved.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if budget.open_attempts() == 0 {
            assert_eq!(*day.net.lock().unwrap(), i64::try_from(est + 9).unwrap());
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "client abort never settled: day_net={}",
            *day.net.lock().unwrap()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(budget.totals().requests, 0);
    assert!(budget.limit_reached().is_none());
    assert_eq!(slow.calls().len(), 1);
}

/// R3 FU2: a cache-only usage report is charged (both estimates), never
/// refunded to zero.
#[tokio::test]
async fn money_reported_cache_only_refunds_reservation() {
    use crate::budget::TurnBudget;
    let reply = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens_details":{"cached_tokens":100}}}"#;
    let stub = BodyStub::ok_with(reply).await;
    let server = Server::new(body_config(&stub)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let expected = est + reply.len() as u64 / 3;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only report must charge both estimates: est={est} bytes={}",
        reply.len()
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!(totals.cache_read, Some(100));
    assert_eq!(totals.estimated, expected);
}

/// R3 overspend: concurrent requests over a paid and a free entry
/// against a capped day: every request is served exactly once (the
/// free entry absorbs what the paid day cannot take), the day stays
/// within the limit, and the books match what the stubs served.
#[tokio::test]
async fn money_overspend_concurrent_capped_day() {
    use crate::budget::TurnBudget;
    let paid = BodyStub::ok_with(
        r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#,
    )
    .await;
    let free = BodyStub::ok().await;
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\n[[providers]]\nname='p1'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\ncost_per_mtok=0.0\n[virtual_models]\nroute=[{{provider='p0',model='m'}},{{provider='p1',model='m'}}]\n",
        paid.addr, free.addr
    );
    let server = Server::new(toml::from_str(&text).unwrap()).await;
    let day = Arc::new(CappedDay::new(200));
    let budget = Arc::new(TurnBudget::new(10_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let addr = server.handle.local_addr();
    let mut joins = Vec::new();
    for _ in 0..30 {
        let client = reqwest::Client::new();
        joins.push(tokio::spawn(async move {
            client
                .post(format!("http://{addr}/v1/chat/completions"))
                .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":9}))
                .send()
                .await
                .unwrap()
                .status()
        }));
    }
    let mut ok = 0u64;
    for join in joins {
        assert_eq!(join.await.unwrap(), StatusCode::OK);
        ok += 1;
    }
    let paid_serves = paid.bodies().len() as u64;
    let free_serves = free.bodies().len() as u64;
    assert!(paid_serves > 0, "paid entry never served");
    assert!(free_serves > 0, "free entry never served");
    assert_eq!(paid_serves + free_serves, ok);
    let day_net = *day.net.lock().unwrap();
    assert_eq!(
        day_net,
        i64::try_from(paid_serves * 15).unwrap(),
        "day holds paid truth only"
    );
    assert!(day_net <= 200, "day over limit: {day_net}");
    let totals = budget.totals();
    assert_eq!(totals.requests, ok);
    assert_eq!(
        totals.input + totals.output,
        paid_serves * 15 + free_serves * 120
    );
}

// ---- Facts through the real gateway, streaming and not ----

/// A streaming 200 cut mid-body keeps the whole reservation.
#[tokio::test]
async fn money_stream_cut_mid_body_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    // Headers and a first chunk go out; the break comes half a second
    // later, so the gateway is deterministically mid-stream.
    let cut = Stub::serve(|_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n",
        ))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-stream cut"))
        });
        std::future::ready(Response::new(Body::from_stream(first.chain(cut))))
    })
    .await;
    let server = Server::new(config(&[&cut])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.text().await.is_err());
    // The worker settles right after the transport error; the day never
    // falls below the whole reservation.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "cut stream refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A client gone in the middle of a stream keeps the whole reservation.
#[tokio::test]
async fn money_client_gone_mid_stream_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (seen, hold) = (arrived.clone(), release.clone());
    let slow = Stub::serve(move |_| {
        let (seen, hold) = (seen.clone(), hold.clone());
        async move {
            seen.notify_one();
            let first = Ok::<_, std::io::Error>(Bytes::from(
                "data: {\"choices\":[{\"delta\":{\"content\":\"hello there\"}}]}\n\n",
            ));
            let rest = async move {
                tokio::time::timeout(std::time::Duration::from_secs(30), hold.notified())
                    .await
                    .ok();
                Ok::<_, std::io::Error>(Bytes::from("data: [DONE]\n\n"))
            };
            Response::new(Body::from_stream(
                stream::iter(vec![first]).chain(stream::once(rest)),
            ))
        }
    })
    .await;
    let server = Server::new(config(&[&slow])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let client = reqwest::Client::new();
    let addr = server.handle.local_addr();
    let response = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // The first chunk arrives, then the client goes away mid-stream.
    let mut body = response.bytes_stream();
    assert!(body.next().await.is_some());
    drop(body);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "abandoned stream refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A client gone in the middle of a whole body keeps the whole
/// reservation: the 200 headers arrived but the body never ended.
#[tokio::test]
async fn money_client_gone_mid_body_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (seen, hold) = (arrived.clone(), release.clone());
    let slow = Stub::serve(move |_| {
        let (seen, hold) = (seen.clone(), hold.clone());
        async move {
            seen.notify_one();
            let first = Ok::<_, std::io::Error>(Bytes::from(r#"{"id":"c","choices":["#));
            let rest = async move {
                tokio::time::timeout(std::time::Duration::from_secs(30), hold.notified())
                    .await
                    .ok();
                Ok::<_, std::io::Error>(Bytes::from(r#"]}"#))
            };
            Response::new(Body::from_stream(
                stream::iter(vec![first]).chain(stream::once(rest)),
            ))
        }
    })
    .await;
    let server = Server::new(config(&[&slow])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let client = reqwest::Client::new();
    let addr = server.handle.local_addr();
    let task = tokio::spawn(async move {
        client
            .post(format!("http://{addr}/v1/chat/completions"))
            .json(&payload)
            .send()
            .await
    });
    // The stub is mid-body: headers went out, the body never ends.
    wait(&arrived).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    task.abort();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "abandoned body refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// FU1 streaming: a client gone while the provider has not answered
/// keeps the whole reservation, stream or not.
#[tokio::test]
async fn money_stream_client_gone_before_answer_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (seen, hold) = (arrived.clone(), release.clone());
    let slow =
        Stub::serve(move |_| gated(seen.clone(), hold.clone(), (StatusCode::OK, CHAT_OK))).await;
    let server = Server::new(config(&[&slow])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":9,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let client = reqwest::Client::new();
    let addr = server.handle.local_addr();
    let task = tokio::spawn(async move {
        client
            .post(format!("http://{addr}/v1/chat/completions"))
            .json(&payload)
            .send()
            .await
    });
    wait(&arrived).await;
    task.abort();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if budget.open_attempts() == 0 {
            assert_eq!(*day.net.lock().unwrap(), i64::try_from(est + 9).unwrap());
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "client abort never settled: day_net={}",
            *day.net.lock().unwrap()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(budget.totals().requests, 0);
}

/// A provider on this machine is reached directly although another one is far
/// away and a proxy is set; the far one goes through that proxy.
#[cfg(test)]
#[tokio::test]
async fn route_the_proxy_is_chosen_by_destination() {
    // Cargo's test harness shares process environment; keep this test's proxy local.
    const CHILD: &str = "WEFTON_PROXY_ISOLATED_TEST";
    if std::env::var_os(CHILD).is_none() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "regression::routing::route_the_proxy_is_chosen_by_destination",
                "--nocapture",
            ])
            .env(CHILD, "1");
        let mut child =
            wefton_process::reap::Waited::spawn(&mut command).expect("start isolated proxy test");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if let Some(status) = child.try_wait().expect("wait for proxy test") {
                assert!(status.success(), "isolated proxy test: {status}");
                return;
            }
            if std::time::Instant::now() >= deadline {
                assert!(child.id_for_words() > 1);
                child.kill().expect("stop isolated proxy test");
                let reap_by = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while child
                    .try_wait()
                    .expect("reap isolated proxy test")
                    .is_none()
                    && std::time::Instant::now() < reap_by
                {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                panic!("isolated proxy test timed out");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    // The proxy says no to everybody.
    let proxy = Stub::fixed(StatusCode::FORBIDDEN).await;
    let address = format!("http://{}/", proxy.addr);
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        std::env::set_var(name, &address);
        std::env::set_var(name.to_lowercase(), &address);
    }
    for name in ["NO_PROXY", "no_proxy"] {
        std::env::remove_var(name);
    }
    let near = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let far = "https://provider.invalid/v1/";
    // The near one first: served, and nobody asked the proxy.
    let mut cfg = config(&[&near, &near]);
    cfg.providers[1].base_url = far.into();
    let server = Server::new(cfg).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    assert!(proxy.calls().is_empty(), "the near one went out");
    // The far one first: it asks the proxy, then the near one takes over.
    let mut cfg = config(&[&near, &near]);
    cfg.providers[0].base_url = far.into();
    let server = Server::new(cfg).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");
    let asked = proxy.calls();
    assert!(!asked.is_empty(), "the far one passed by the proxy");
    for call in asked {
        assert!(call.starts_with("CONNECT "), "{call}");
        assert!(call.contains("provider.invalid:443"), "{call}");
    }
}

/// A key a provider puts into its headers never reaches the client: `x-*`
/// headers and content-type parameters are dropped.
#[tokio::test]
async fn route_a_key_in_a_response_header_is_masked() {
    let echo = Stub::serve(|_| {
        let mut response = (StatusCode::OK, CHAT_OK).into_response();
        response
            .headers_mut()
            .insert("x-echo", "it was a-key-to-be-masked!".parse().unwrap());
        response.headers_mut().insert(
            "content-type",
            "text/plain; key=a-key-to-be-masked".parse().unwrap(),
        );
        std::future::ready(response)
    })
    .await;
    let mut cfg = config(&[&echo]);
    cfg.providers[0].api_key = "a-key-to-be-masked".to_owned().into();
    let server = Server::new(cfg).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert!(!response.headers().contains_key("x-echo"));
    assert_eq!(response.headers()["content-type"], "text/plain");
}

#[tokio::test]
async fn route_numeric_headers_do_not_reveal_a_numeric_key() {
    let stub = Stub::serve(|_| async {
        let mut response = (StatusCode::OK, CHAT_OK).into_response();
        response
            .headers_mut()
            .insert("ratelimit-limit", "1987654321".parse().unwrap());
        response
            .headers_mut()
            .insert("ratelimit-remaining", "7".parse().unwrap());
        response
    })
    .await;
    let mut cfg = config(&[&stub]);
    cfg.providers[0].api_key = "987654321".to_owned().into();
    let server = Server::new(cfg).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert!(!response.headers().contains_key("ratelimit-limit"));
    assert_eq!(response.headers()["ratelimit-remaining"], "7");
}

/// A provider that names only the cost of an answer: the cost is kept, and the
/// tokens are estimated on their own.
#[tokio::test]
async fn money_a_report_with_only_a_cost_keeps_the_cost() {
    use crate::budget::TurnBudget;
    let reply = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"cost":0.5}}"#;
    let stub = BodyStub::ok_with(reply).await;
    let server = Server::new(body_config(&stub)).await;
    let budget = Arc::new(TurnBudget::new(100_000, Arc::new(CountingDay::default())));
    server.handle.set_budget(budget.clone());
    drain(server.post("chat/completions", false)).await;
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!(totals.cost, Some(500_000_000));
    assert_eq!(totals.output, reply.len() as u64 / 3);
    assert_eq!(totals.estimated, totals.input + totals.output);
}

/// A stream that names a part of its usage and then breaks off: a part is no
/// whole report, so all that was reserved stays, marked estimated.
#[tokio::test]
async fn money_a_cut_stream_with_a_part_of_its_usage_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    let cut = Stub::serve(|_| {
        let start = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7,\"output_tokens\":1}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":12}}\n\n";
        let cut = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            Err(std::io::Error::other("cut"))
        };
        let start = futures_util::stream::iter(vec![Ok(Bytes::from(start))]);
        let body = futures_util::StreamExt::chain(start, futures_util::stream::once(cut));
        std::future::ready(Response::new(Body::from_stream(body)))
    })
    .await;
    let mut cfg = config(&[&cut]);
    cfg.providers[0].api = crate::config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let sent = server
        .req(Method::POST, "messages")
        .json(&payload)
        .send()
        .await;
    if let Ok(response) = sent {
        let _ = response.bytes().await;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while budget.open_attempts() > 0 || cut.calls().is_empty() {
        assert!(std::time::Instant::now() < deadline, "never settled");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let totals = budget.totals();
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    assert_eq!((totals.input, totals.output), (est, 500));
    assert_eq!(totals.estimated, est + 500);
    assert_eq!(*day.net.lock().unwrap(), 531);
}

/// A cut 500 error body is no whole answer: the whole reservation stays.
#[tokio::test]
async fn money_error_body_cut_500_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    // Error headers and a first chunk go out; the break comes half a
    // second later, so the gateway is deterministically inside the
    // error-body read.
    let cut = Stub::serve(|_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            r#"{"error":{"message":"bo"#,
        ))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-error cut"))
        });
        let mut res = Response::new(Body::from_stream(first.chain(cut)));
        *res.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        std::future::ready(res)
    })
    .await;
    let server = Server::new(config(&[&cut])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "a cut 500 body must keep the whole reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// Nor is a cut 400 error body: the whole reservation stays, and the
/// refusal still passes through.
#[tokio::test]
async fn money_error_body_cut_400_keeps_the_whole_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    // Error headers and a first chunk go out; the break comes half a
    // second later, so the gateway is deterministically inside the
    // error-body read.
    let cut = Stub::serve(|_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(
            r#"{"error":{"message":"ba"#,
        ))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-error cut"))
        });
        let mut res = Response::new(Body::from_stream(first.chain(cut)));
        *res.status_mut() = StatusCode::BAD_REQUEST;
        std::future::ready(res)
    })
    .await;
    let server = Server::new(config(&[&cut])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "a cut 400 body must keep the whole reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// FU2 streaming: a cache-only usage report on a stream is charged
/// (both estimates), never refunded to zero.
#[tokio::test]
async fn money_stream_cache_only_usage_is_charged() {
    use crate::budget::TurnBudget;
    use futures_util::StreamExt;
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens_details\":{\"cached_tokens\":100}}}\n\ndata: [DONE]\n\n";
    let stub = Stub::fixed(sse).await;
    let server = Server::new(config(&[&stub])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.bytes_stream();
    while body.next().await.is_some() {}
    drop(body);
    let expected = est + sse.len() as u64 / 3;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if budget.totals().requests == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stream never settled: {:?}",
            budget.totals()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only stream must charge both estimates: est={est} bytes={}",
        sse.len()
    );
    let totals = budget.totals();
    assert_eq!(totals.cache_read, Some(100));
    assert_eq!(totals.estimated, expected);
}

/// A translated stream of more than 64 KiB that never ends properly
/// keeps the whole reservation: no terminal event, no reading.
#[tokio::test]
async fn money_translated_stream_unreadable_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    // Anthropic-shaped deltas, padded past 64 KiB, ending cleanly but
    // with no message_stop: the translator signals an error, never a
    // completion.
    let mut sse = String::from(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"m\"}}\n\n",
    );
    while sse.len() <= 64 * 1024 {
        sse.push_str("event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"padpadpadpadpadpadpadpad\"}}\n\n");
    }
    let bytes = Bytes::from(sse);
    let stub = Stub::serve(move |_| {
        let bytes = bytes.clone();
        std::future::ready(Response::new(Body::from(bytes)))
    })
    .await;
    let mut cfg = config(&[&stub]);
    cfg.providers[0].api = crate::config::ApiFormat::Anthropic;
    let server = Server::new(cfg).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let text = response.text().await.unwrap();
    assert!(text.contains("message_stop"), "{text}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "unreadable translated stream refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A 429 over a failed and a cooling candidate names each one and sets
/// Retry-After to the earliest cooldown.
#[tokio::test]
async fn money_cooling_429_sets_earliest_retry_after() {
    use axum::body::Body;
    let bad = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"}}"#,
    ))
    .await;
    let limited = Stub::serve(|_| async {
        let mut res = Response::new(Body::from(r#"{"error":{"message":"slow down"}}"#));
        *res.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        res.headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static("60"));
        res
    })
    .await;
    let server = Server::new(config(&[&bad, &limited])).await;
    // First request cools the second entry down for 60 seconds.
    let first = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .expect("a cooling candidate sets Retry-After");
    assert!((55..=60).contains(&retry), "Retry-After = {retry}");
    let text = response.text().await.unwrap();
    assert!(
        text.contains("p0/m failed with status 500: the provider had an internal server error"),
        "{text}"
    );
    assert!(
        text.contains(&format!("p1/m cooling, retry in {retry}s")),
        "{text}"
    );
}

// ---- Every doubt keeps the reservation ----

/// A same-format 200 whose body is not the JSON it
/// claims (`x`) is unreadable: the whole reservation stays. The body
/// still passes through untouched (CR-GATEWAY pins pass-through), but
/// it is never estimated and never counts a request.
#[tokio::test]
async fn money_same_format_invalid_json_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    // A 200 that is no answer of the route's API is a refusal with the
    // body's own fault: it fails over (502 with one entry), never through.
    let stub = BodyStub::ok_with("x").await;
    let server = Server::new(body_config(&stub)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(response
        .text()
        .await
        .unwrap()
        .contains("internal server error"));
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "same-format invalid 200 refunded output reservation: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// A 200 with an empty body fails over and keeps the
/// whole reservation, never the input estimate from zero bytes.
#[tokio::test]
async fn money_empty_200_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    let stub = BodyStub::ok_with("").await;
    let server = Server::new(body_config(&stub)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(text.contains("returned an empty body"), "{text}");
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "empty 200 counted an estimate from zero bytes: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

/// An explicitly empty 200 stream fails over and
/// keeps the whole reservation; it lacks its terminal event.
#[tokio::test]
async fn money_empty_stream_keeps_full_reservation() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed("").await;
    let server = Server::new(config(&[&stub])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(est + 500).unwrap(),
        "empty stream counted an estimate from zero bytes: est={est}"
    );
    assert_eq!(budget.totals().requests, 0);
}

fn anthropic_single_config(addr: &std::net::SocketAddr) -> Config {
    let text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n[[providers]]\nname='p0'\nenabled=true\nbase_url='http://{addr}/v1/'\napi_key='dummy'\nmodels=['m']\napi='anthropic'\n[virtual_models]\nroute=[{{provider='p0',model='m'}}]\n",
    );
    toml::from_str(&text).unwrap()
}

/// Anthropic cache-only usage in a buffered answer is
/// not an input total. The input stays Unknown, so settle charges the
/// input estimate; only the cache number the provider wrote is a
/// number.
#[tokio::test]
async fn money_anthropic_cache_only_buffered_leaves_input_unknown() {
    use crate::budget::TurnBudget;
    let reply = r#"{"id":"m","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn","usage":{"cache_read_input_tokens":1}}"#;
    let stub = BodyStub::ok_with(reply).await;
    let server = Server::new(anthropic_single_config(&stub.addr)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "messages")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let expected = est + reply.len() as u64 / 3;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only input must be the estimate, not 1: est={est}"
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 1);
    assert_eq!((totals.input, totals.output), (est, reply.len() as u64 / 3));
    assert_eq!(totals.cache_read, Some(1));
    assert_eq!(totals.estimated, expected);
}

/// The same cache-only usage on an error body. The
/// report still wins over the refusal, with an Unknown input.
#[tokio::test]
async fn money_anthropic_cache_only_error_leaves_input_unknown() {
    use crate::budget::TurnBudget;
    let err = r#"{"type":"error","error":{"type":"invalid_request_error","message":"bad"},"usage":{"cache_read_input_tokens":1}}"#;
    let stub = Stub::fixed((StatusCode::BAD_REQUEST, err)).await;
    let server = Server::new(anthropic_single_config(&stub.addr)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "messages")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let expected = est + err.len() as u64 / 3;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only error input must be the estimate, not 1: est={est}"
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 0);
    assert_eq!((totals.input, totals.output), (est, err.len() as u64 / 3));
    assert_eq!(totals.cache_read, Some(1));
}

/// The same cache-only usage on a stream. The
/// message_start report keeps its cache number with an Unknown input.
#[tokio::test]
async fn money_anthropic_cache_only_stream_leaves_input_unknown() {
    use crate::budget::TurnBudget;
    use futures_util::StreamExt;
    let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"usage\":{\"cache_read_input_tokens\":1}}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let stub = Stub::fixed(sse).await;
    let server = Server::new(anthropic_single_config(&stub.addr)).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let est = serde_json::to_vec(&payload).unwrap().len() as u64 / 3;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "messages")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.bytes_stream();
    while body.next().await.is_some() {}
    drop(body);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if budget.totals().requests == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stream never settled: {:?}",
            budget.totals()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let expected = est + sse.len() as u64 / 3;
    assert_eq!(
        *day.net.lock().unwrap(),
        i64::try_from(expected).unwrap(),
        "cache-only stream input must be the estimate, not 1: est={est}"
    );
    let totals = budget.totals();
    assert_eq!(totals.cache_read, Some(1));
    assert_eq!(totals.estimated, expected);
}

/// A valid large usage event counts even when transport splits it: 7 + 42.
#[tokio::test]
async fn money_oversized_split_usage_event_counts() {
    use crate::budget::TurnBudget;
    use futures_util::StreamExt;
    let padding = "p".repeat(1 << 20);
    let sse = format!(
        "data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":7,\"output_tokens\":42}},\"padding\":\"{padding}\"}}\n\ndata: [DONE]\n\n"
    );
    assert!(sse.len() > (1 << 20), "event must exceed 1 MiB");
    let stub = Stub::fixed(sse).await;
    let server = Server::new(config(&[&stub])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true});
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.bytes_stream();
    while body.next().await.is_some() {}
    drop(body);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if *day.net.lock().unwrap() == 49 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stream never settled: {:?}",
            budget.totals()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        *day.net.lock().unwrap(),
        49,
        "usage in the overgrown event was dropped"
    );
    let totals = budget.totals();
    assert_eq!((totals.input, totals.output), (7, 42));
    assert_eq!(totals.estimated, 0);
    assert_eq!(totals.requests, 1);
}

#[tokio::test]
async fn money_malformed_oversized_usage_is_not_counted_as_a_request() {
    use crate::budget::TurnBudget;
    use futures_util::StreamExt;
    let usage = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"output_tokens\":42}}\n";
    let sse = format!("{usage}data: {}\n\ndata: [DONE]\n\n", "p".repeat(1 << 20));
    let stub = Stub::fixed(sse).await;
    let server = Server::new(config(&[&stub])).await;
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500,"stream":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.bytes_stream();
    while body.next().await.is_some() {}
    drop(body);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while *day.net.lock().unwrap() != 49 {
        assert!(
            std::time::Instant::now() < deadline,
            "stream never settled: {:?}",
            budget.totals()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let totals = budget.totals();
    assert_eq!((totals.input, totals.output), (7, 42));
    assert_eq!(totals.requests, 0, "the malformed event is rejected");
}

/// A usage object sent before the body is cut counts where it is larger than
/// the reservation; the rest of the reservation stays, for nobody saw the end.
#[tokio::test]
async fn money_usage_before_a_cut_counts_where_it_is_larger() {
    use crate::budget::TurnBudget;
    use axum::body::Body;
    use futures_util::{stream, StreamExt};
    let whole = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"served"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120}}"#;
    // The whole answer goes out; the break comes half a second later,
    // so the gateway is deterministically inside the body read.
    let cut = Stub::serve(move |_| {
        let first = stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from(whole))]);
        let cut = stream::once(async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Err::<Bytes, std::io::Error>(std::io::Error::other("mid-body cut"))
        });
        std::future::ready(Response::new(Body::from_stream(first.chain(cut))))
    })
    .await;
    let server = Server::new(config(&[&cut])).await;
    let payload = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":500});
    let day = Arc::new(CountingDay::default());
    let budget = Arc::new(TurnBudget::new(100_000, day.clone()));
    server.handle.set_budget(budget.clone());
    let response = server
        .req(Method::POST, "chat/completions")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        *day.net.lock().unwrap(),
        600,
        "the larger of each part stays"
    );
    let totals = budget.totals();
    assert_eq!(totals.requests, 0);
    assert_eq!((totals.input, totals.output), (100, 500));
    assert_eq!(totals.estimated, 600);
}

/// R4 follow-up: a stateful follow-up pinned to a failed owner answers
/// with the bilingual text like its neighbours, keeping its specific
/// lead sentence.
#[tokio::test]
async fn money_pinned_exhaustion_is_bilingual() {
    let stub = Stub::fixed((
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":{"message":"boom"}}"#,
    ))
    .await;
    let server = Server::new(config(&[&stub])).await;
    server.state().response_affinity.pin("responses/r1", "p0");
    let response = server
        .req(Method::POST, "responses")
        .json(&serde_json::json!({"model":"route","input":"hi","previous_response_id":"r1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(text.contains("holds the state for 'r1'"), "{text}");
    assert!(text.contains("gateway_no_eligible_upstream"), "{text}");
    assert!(text.contains("message_zh_tw"), "{text}");
}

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

#[tokio::test]
async fn routebig_gateway_provider_error_choice_reaches_client() {
    let stub =
        Stub::fixed("data: {\"choices\":[{\"error\":{\"message\":\"provider's own words\"}}]}\n\n")
            .await;
    let server = Server::new(config(&[&stub])).await;
    let text = drain(server.post("chat/completions", true)).await;
    assert!(!text.contains("provider's own words"), "{text:?}");
    assert!(text.contains("the provider"), "{text:?}");
    assert!(text.contains("error"), "{text:?}");
    assert!(!text.contains("choices"), "{text:?}");
}

#[tokio::test]
async fn routebig_gateway_provider_error_closes_upstream() {
    use futures_util::StreamExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Closed(std::sync::Arc<AtomicBool>);
    impl Drop for Closed {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let closed = std::sync::Arc::new(AtomicBool::new(false));
    let signal = closed.clone();
    let stub = Stub::serve(move |_| {
        let guard = Closed(signal.clone());
        async move {
            let frame = Ok::<_, axum::Error>(Bytes::from_static(
                b"data: {\"choices\":[{\"error\":{\"message\":\"provider failed\"}}]}\n\n",
            ));
            let stream = futures_util::stream::iter([frame])
                .chain(futures_util::stream::pending())
                .map(move |item| {
                    let _ = &guard;
                    item
                });
            Response::new(Body::from_stream(stream))
        }
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let text = tokio::time::timeout(
        Duration::from_secs(5),
        drain(server.post("chat/completions", true)),
    )
    .await
    .expect("gateway left the faulted stream open");
    assert!(!text.contains("provider failed"), "{text:?}");
    assert!(text.contains("the provider"), "{text:?}");
    tokio::time::timeout(Duration::from_secs(5), async {
        while !closed.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("upstream was not closed");
}

#[tokio::test]
async fn routebig_gateway_live_large_events_release_room() {
    use futures_util::StreamExt;
    let wire = format!(
        "data: {{\"choices\":[{{}}],\"padding\":\"{}\"}}\n\n",
        "x".repeat((16 << 20) - 128)
    );
    let expected = wire.len();
    let wire = Bytes::from(wire);
    let stub = Stub::serve(move |_| {
        let wire = wire.clone();
        async move {
            let stream = futures_util::stream::iter([Ok::<_, axum::Error>(wire)])
                .chain(futures_util::stream::pending());
            Response::new(Body::from_stream(stream))
        }
    })
    .await;
    let server = Server::new(config(&[&stub])).await;
    let mut held = Vec::new();
    for _ in 0..3 {
        let response = server.post("chat/completions", true).send().await.unwrap();
        let mut body = response.bytes_stream();
        let mut received = 0;
        tokio::time::timeout(Duration::from_secs(60), async {
            while received < expected - 4096 {
                let chunk = body
                    .next()
                    .await
                    .expect("stream ended")
                    .expect("stream read");
                assert!(!chunk
                    .windows(b"gateway_busy".len())
                    .any(|w| w == b"gateway_busy"));
                received += chunk.len();
            }
        })
        .await
        .expect("large event was not forwarded");
        held.push(body);
    }
}

#[tokio::test]
async fn routebig_gateway_oversized_event_faults() {
    let mut wire = b"data: ".to_vec();
    wire.resize(17 << 20, b'x');
    wire.extend_from_slice(b"\n\ndata: [DONE]\n\n");
    let stub = Stub::fixed(String::from_utf8(wire).unwrap()).await;
    let server = Server::new(config(&[&stub])).await;
    let text = tokio::time::timeout(Duration::from_secs(30), async {
        server
            .req(Method::POST, "responses")
            .json(&json!({"model":"route","input":"hi","stream":true}))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    })
    .await
    .expect("oversized stream did not end");
    assert!(text.contains("event_too_large"), "{text:?}");
    assert!(!text.contains("[DONE]"), "{text:?}");
}

#[tokio::test]
async fn routebig_responses_gateway_large_event_passes() {
    let wire = format!(
        "data: {{\"type\":\"response.completed\",\"response\":{{\"text\":\"{}\"}}}}\n\n",
        "x".repeat(2 * 1024 * 1024)
    );
    let stub = Stub::fixed(wire.clone()).await;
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
    assert!(text == wire, "large response event was not forwarded whole");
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

/// A provider can bill unseen stored context; a turn budget cannot estimate it.
#[tokio::test]
async fn money_budget_refuses_hidden_response_and_conversation_context() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, RESPONSES_OK)).await;
    let server = Server::new(config(&[&stub])).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    server.state().response_affinity.pin("responses/r1", "p0");
    server
        .state()
        .response_affinity
        .pin("conversations/c1", "p0");
    for extra in [
        serde_json::json!({"previous_response_id":"r1"}),
        serde_json::json!({"conversation":"c1"}),
        serde_json::json!({"conversation":{"id":"c1"}}),
    ] {
        let mut payload =
            serde_json::json!({"model":"route", "input":"hello", "max_output_tokens":9});
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let response = server
            .req(Method::POST, "responses")
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let text = response.text().await.unwrap();
        assert!(
            text.contains("full input") && text.contains("完整輸入"),
            "{text}"
        );
    }
    assert_eq!(
        stub.calls().len(),
        0,
        "no hidden context reached a provider"
    );
    let response = server.req(Method::POST, "responses")
        .json(&serde_json::json!({"model":"route", "input":"hello", "max_output_tokens":9, "conversation":null, "previous_response_id":null}))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(stub.calls().len(), 1);
}

#[tokio::test]
async fn money_budget_refuses_unpinned_hidden_context_without_upstream_get() {
    use crate::budget::TurnBudget;
    let stub = Stub::fixed((StatusCode::OK, RESPONSES_OK)).await;
    let server = Server::new(config(&[&stub])).await;
    server
        .handle
        .set_budget(Arc::new(TurnBudget::new(100_000, Arc::new(OpenDay))));
    let response = server
        .req(Method::POST, "responses")
        .json(&serde_json::json!({
            "model": "route",
            "input": "hello",
            "max_output_tokens": 9,
            "previous_response_id": "unpinned-r1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("full input") && text.contains("完整輸入"),
        "{text}"
    );
    assert_eq!(
        stub.calls().len(),
        0,
        "unpinned hidden context must not issue upstream GET under a token budget: {:?}",
        stub.calls()
    );
}

#[tokio::test]
async fn hidden_response_context_passes_without_a_limit_or_on_a_free_model() {
    use crate::budget::{DayLedger, TurnBudget};
    struct UnlimitedDay;
    impl DayLedger for UnlimitedDay {
        fn take(&self, _need: u64, want: u64) -> u64 {
            want
        }
        fn correct(&self, _delta: i64) {}
        fn limit(&self) -> Option<u64> {
            None
        }
    }
    for mode in 0..3 {
        let stub = Stub::fixed((StatusCode::OK, RESPONSES_OK)).await;
        let mut cfg = config(&[&stub]);
        if mode == 2 {
            cfg.providers[0].cost_per_mtok = Some(0.0);
        }
        let server = Server::new(cfg).await;
        if mode != 0 {
            let turn = if mode == 1 { u64::MAX } else { 100_000 };
            server
                .handle
                .set_budget(Arc::new(TurnBudget::new(turn, Arc::new(UnlimitedDay))));
        }
        server.state().response_affinity.pin("responses/r1", "p0");
        server
            .state()
            .response_affinity
            .pin("conversations/c1", "p0");
        for extra in [
            serde_json::json!({"previous_response_id":"r1"}),
            serde_json::json!({"conversation":"c1"}),
        ] {
            let mut body =
                serde_json::json!({"model":"route", "input":"hello", "max_output_tokens":9});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let response = server
                .req(Method::POST, "responses")
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "mode {mode}");
        }
        assert_eq!(stub.calls().len(), 2);
    }
}
