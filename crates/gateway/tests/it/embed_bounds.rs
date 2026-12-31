//! ACCEPTANCE: embedded gateway bounds.
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use wefton_gateway::{config::Config, start, MAX_REQUEST_BYTES};

fn config_for(upstream: SocketAddr, extra_server: &str) -> Config {
    toml::from_str(&format!(
        "[server]\nhost='127.0.0.1'\nport=0\napi_keys=['embed-bound-token']\n{extra_server}\
         [[providers]]\nname='upstream'\nenabled=true\nbase_url='http://{upstream}/v1/'\n\
         api_key='upstream-secret'\nmodels=['upstream-m']\n[virtual_models]\n\
         route=[{{provider='upstream',model='upstream-m'}}]\n"
    ))
    .unwrap()
}

fn assert_bilingual_error(body: &[u8], reason: &str, en: &str, zh: &str) {
    let parsed: serde_json::Value = serde_json::from_slice(body).expect("error body is JSON");
    assert_eq!(
        parsed["error"]["reason"].as_str().expect("reason code"),
        reason
    );
    assert_eq!(parsed["error"]["message"].as_str().expect("EN message"), en);
    let translated = parsed["error"]["message_zh_tw"]
        .as_str()
        .expect("zh-TW message");
    assert_eq!(translated, zh);
    assert!(
        !translated.is_empty(),
        "zh-TW message is present for {reason}"
    );
    assert!(
        !translated.bytes().any(|b| b.is_ascii_alphabetic()),
        "no English interpolated into the zh-TW line: {translated}"
    );
}

async fn holding_upstream() -> (
    SocketAddr,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
    tokio::task::JoinHandle<()>,
) {
    let gate = Arc::new(tokio::sync::Notify::new());
    let arrived = Arc::new(tokio::sync::Notify::new());
    let gate_handler = gate.clone();
    let arrived_handler = arrived.clone();
    let router = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |_body: String| {
            let gate = gate_handler.clone();
            let arrived = arrived_handler.clone();
            async move {
                arrived.notify_one();
                gate.notified().await;
                axum::Json(serde_json::json!({
                    "id": "held",
                    "object": "chat.completion",
                    "model": "upstream-m",
                    "choices": [],
                    "usage": {"prompt_tokens": 1, "completion_tokens": 1},
                }))
            }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    });
    (addr, gate, arrived, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_requests_beyond_cap_get_503() {
    let (upstream_addr, gate, arrived, task) = holding_upstream().await;
    let gateway = start(
        config_for(upstream_addr, "max_in_flight_requests=1\n"),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let addr = gateway.local_addr();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap();
    let body = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}]});
    let first = tokio::spawn({
        let client = client.clone();
        let body = body.clone();
        async move {
            client
                .post(format!("http://{addr}/v1/chat/completions"))
                .bearer_auth("embed-bound-token")
                .json(&body)
                .send()
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(60), arrived.notified())
        .await
        .expect("first request must reach the stub upstream");
    let shed = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth("embed-bound-token")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(shed.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    assert_bilingual_error(
        shed.text().await.unwrap().as_bytes(),
        "gateway_concurrency_limited",
        "Gateway is at its concurrent request limit; retry shortly",
        "閘道已達並行要求上限，請稍後再試",
    );
    gate.notify_one();
    let first = first.await.unwrap().unwrap().error_for_status().unwrap();
    assert_eq!(first.status(), reqwest::StatusCode::OK);
    gateway.shutdown().await;
    task.abort();
}

async fn holding_stream_upstream() -> (
    SocketAddr,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
    Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let gate = Arc::new(tokio::sync::Notify::new());
    let arrived = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let gate_handler = gate.clone();
    let arrived_handler = arrived.clone();
    let calls_handler = calls.clone();
    let router = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let gate = gate_handler.clone();
            let arrived = arrived_handler.clone();
            let calls = calls_handler.clone();
            async move {
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n > 0 {
                    return axum::response::Response::builder()
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(
                            serde_json::json!({
                                "id": "held-done",
                                "object": "chat.completion",
                                "model": "upstream-m",
                                "choices": [],
                                "usage": {"prompt_tokens": 1, "completion_tokens": 1},
                            })
                            .to_string(),
                        ))
                        .unwrap();
                }
                arrived.notify_one();
                let stream = futures_util::stream::unfold(Some(gate), |state| async move {
                    let gate = state?;
                    gate.notified().await;
                    Some((
                        Ok::<_, std::convert::Infallible>(bytes::Bytes::from(
                            "data: {\"id\":\"held\"}\n\n",
                        )),
                        None,
                    ))
                });
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from_stream(stream))
                    .unwrap()
            }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    });
    (addr, gate, arrived, calls, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streaming_body_holds_the_permit() {
    let (upstream_addr, gate, arrived, _calls, task) = holding_stream_upstream().await;
    let gateway = start(
        config_for(upstream_addr, "max_in_flight_requests=1\n"),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let addr = gateway.local_addr();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap();
    let stream_body = serde_json::json!({"model":"route","stream":true,"messages":[{"role":"user","content":"hi"}]});
    let first = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth("embed-bound-token")
        .json(&stream_body)
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), reqwest::StatusCode::OK);
    tokio::time::timeout(Duration::from_secs(60), arrived.notified())
        .await
        .expect("first streaming request must reach the stub upstream");
    // The first streaming body is still open, so the permit is still held:
    // a second streaming request must be shed with 503.
    let shed = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth("embed-bound-token")
        .json(&stream_body)
        .send()
        .await
        .unwrap();
    assert_eq!(shed.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    assert_bilingual_error(
        shed.text().await.unwrap().as_bytes(),
        "gateway_concurrency_limited",
        "Gateway is at its concurrent request limit; retry shortly",
        "閘道已達並行要求上限，請稍後再試",
    );
    // Dropping the first body releases the permit; the next request succeeds.
    drop(first);
    // Let the held upstream stream finish so its task can exit.
    gate.notify_one();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let third = loop {
        let response = client
            .post(format!("http://{addr}/v1/chat/completions"))
            .bearer_auth("embed-bound-token")
            .json(&stream_body)
            .send()
            .await
            .unwrap();
        if response.status() != reqwest::StatusCode::SERVICE_UNAVAILABLE {
            break response;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "permit was not released"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(third.status(), reqwest::StatusCode::OK);
    let _ = third.text().await.unwrap();
    gateway.shutdown().await;
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unauthorized_has_bilingual_reason() {
    let (upstream_addr, gate, _arrived, task) = holding_upstream().await;
    let gateway = start(
        config_for(upstream_addr, ""),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let addr = gateway.local_addr();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let body = serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}]});
    let denied = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_bilingual_error(
        denied.text().await.unwrap().as_bytes(),
        "gateway_unauthorized",
        "Missing or invalid API key",
        "缺少或無效的金鑰",
    );
    gate.notify_one();
    gateway.shutdown().await;
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_bodies_are_bounded() {
    let (upstream_addr, gate, arrived, task) = holding_upstream().await;
    let gateway = start(
        config_for(upstream_addr, ""),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let addr = gateway.local_addr();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let over = vec![b'x'; MAX_REQUEST_BYTES + 1];
    let rejected = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth("embed-bound-token")
        .header("content-type", "application/json")
        .body(over)
        .send()
        .await
        .unwrap();
    assert_eq!(
        rejected.status(),
        reqwest::StatusCode::PAYLOAD_TOO_LARGE,
        "a body over the cap must be rejected before touching upstream"
    );
    assert_bilingual_error(
        rejected.text().await.unwrap().as_bytes(),
        "gateway_payload_too_large",
        "Request body exceeds the size limit",
        "要求本文超出大小限制",
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(200), arrived.notified())
            .await
            .is_err(),
        "the rejected body must never reach upstream"
    );
    let at_cap = vec![b'x'; MAX_REQUEST_BYTES];
    let passed_size_gate = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth("embed-bound-token")
        .header("content-type", "application/json")
        .body(at_cap)
        .send()
        .await
        .unwrap();
    assert_eq!(
        passed_size_gate.status(),
        reqwest::StatusCode::BAD_REQUEST,
        "a body exactly at the cap passes the size gate (invalid JSON, not 413)"
    );
    gate.notify_one();
    gateway.shutdown().await;
    task.abort();
}

async fn raw_status(addr: SocketAddr, host: Option<&str>) -> (u16, Vec<(String, String)>, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::net::TcpStream::connect(addr),
    )
    .await
    .unwrap()
    .unwrap();
    let mut request =
        "POST /v1/chat/completions HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            .to_string();
    if let Some(host) = host {
        request.push_str(&format!("Host: {host}\r\n"));
    }
    request.push_str("Connection: close\r\n\r\n{}");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut raw))
        .await
        .expect("response did not close")
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    (status, headers, body.as_bytes().to_vec())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_loopback_host_is_rejected() {
    let (upstream_addr, gate, _arrived, task) = holding_upstream().await;
    let gateway = start(
        config_for(upstream_addr, ""),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let addr = gateway.local_addr();
    let (foreign_status, _, foreign_body) = raw_status(addr, Some("evil.example.com")).await;
    assert_eq!(foreign_status, 403);
    assert_bilingual_error(
        &foreign_body,
        "gateway_forbidden_host",
        "Host must be a loopback address",
        "主機必須是回送位址",
    );
    let (loopback_status, _, _) =
        raw_status(addr, Some(&format!("127.0.0.1:{}", addr.port()))).await;
    assert_eq!(
        loopback_status, 401,
        "a loopback Host must pass the host guard and reach auth"
    );
    let (upper_status, _, _) = raw_status(addr, Some("LOCALHOST")).await;
    assert_eq!(upper_status, 401, "Host matching must be case-insensitive");
    let (missing_status, _, _) = raw_status(addr, None).await;
    assert!(
        missing_status == 401 || missing_status == 400,
        "unexpected status without Host: {missing_status}"
    );
    gate.notify_one();
    gateway.shutdown().await;
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upstream_names_resolve_through_the_system_resolver() {
    let capture = install_log_capture();
    let (held_addr, gate, arrived, task) = holding_upstream().await;
    let mut config = config_for(held_addr, "");
    config.providers[0].base_url = format!("http://localhost:{}/v1/", held_addr.port());
    let gateway = start(config, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let addr = gateway.local_addr();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap();
    let pending = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .post(format!("http://{addr}/v1/chat/completions"))
                .bearer_auth("embed-bound-token")
                .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}]}))
                .send()
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(60), arrived.notified())
        .await
        .expect("request must reach the upstream");
    gate.notify_one();
    let response = pending.await.unwrap().unwrap().error_for_status().unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let mut bogus = config_for(held_addr, "");
    bogus.providers[0].base_url = format!(
        "http://nonexistent-invalid-wefton-test.invalid:{}/v1/",
        held_addr.port()
    );
    let bogus_gateway = start(bogus, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    bogus_gateway.shutdown().await;
    tokio::task::yield_now().await;
    let logs = capture.text.lock().unwrap().join("\n");
    assert!(
        !logs.contains("pre-resolution"),
        "upstream names must resolve through the system resolver without pinned DNS lookups: {logs}"
    );
    gateway.shutdown().await;
    task.abort();
}

#[derive(Clone)]
struct Capture {
    text: Arc<std::sync::Mutex<Vec<String>>>,
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Visitor(String);
        impl tracing::field::Visit for Visitor {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                use std::fmt::Write;
                let _ = write!(self.0, " {field}={value:?}");
            }
        }
        let mut visitor = Visitor(String::new());
        event.record(&mut visitor);
        self.text.lock().unwrap().push(visitor.0);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

static LOG_CAPTURE: std::sync::OnceLock<Capture> = std::sync::OnceLock::new();

fn install_log_capture() -> Capture {
    LOG_CAPTURE
        .get_or_init(|| {
            let capture = Capture {
                text: Arc::new(std::sync::Mutex::new(Vec::new())),
            };
            let _ = tracing::dispatcher::set_global_default(tracing::dispatcher::Dispatch::new(
                capture.clone(),
            ));
            capture
        })
        .clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keys_and_tokens_never_reach_logs() {
    let capture = install_log_capture();
    let (upstream_addr, gate, arrived, task) = holding_upstream().await;
    let mut config = config_for(upstream_addr, "");
    config.server.api_keys = vec!["leak-probe-bearer-token".to_string().into()];
    config.providers[0].api_key = "\x6ceak-probe-upstream-key".to_string().into();
    let gateway = start(config, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let addr = gateway.local_addr();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap();
    let form = |client: &reqwest::Client, addr: SocketAddr, token: Option<&str>| {
        let mut request = client
            .post(format!("http://{addr}/v1/chat/completions"))
            .json(
                &serde_json::json!({"model":"route","messages":[{"role":"user","content":"hi"}]}),
            );
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request
    };
    assert_eq!(
        form(&client, addr, None).send().await.unwrap().status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        form(&client, addr, Some("wrong-token"))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    let pending = tokio::spawn({
        let client = client.clone();
        async move {
            form(&client, addr, Some("leak-probe-bearer-token"))
                .send()
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(60), arrived.notified())
        .await
        .expect("request must reach the upstream");
    gate.notify_one();
    pending.await.unwrap().unwrap().error_for_status().unwrap();
    let (foreign_status, _, foreign_body) = raw_status(addr, Some("evil.example.com")).await;
    assert_eq!(foreign_status, 403);
    assert_bilingual_error(
        &foreign_body,
        "gateway_forbidden_host",
        "Host must be a loopback address",
        "主機必須是回送位址",
    );
    gateway.shutdown().await;
    task.abort();
    tokio::task::yield_now().await;
    let logs = capture.text.lock().unwrap().join("\n");
    for secret in ["leak-probe-bearer-token", "leak-probe-upstream-key"] {
        assert!(
            !logs.contains(secret),
            "a credential reached the logs: {logs}"
        );
    }
}
