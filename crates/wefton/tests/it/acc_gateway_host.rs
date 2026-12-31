//! ACCEPTANCE:
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use wefton::app_entry::gateway_host::{GatewayHost, LaunchedGateway};

const IO_TIMEOUT: Duration = Duration::from_secs(60);
const ACCEPT_DEADLINE: Duration = Duration::from_secs(60);

type HttpResponse = (u16, Vec<(String, String)>, Vec<u8>);
type CheckRequest = Box<dyn Fn(&[(String, String)], &serde_json::Value) + Send>;

fn assert_bilingual_gateway_error(body: &str, reason: &str, en: &str, zh: &str) {
    let parsed: serde_json::Value = serde_json::from_str(body).expect("error body is JSON");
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

fn assert_bilingual_anthropic_error(body: &str, reason: &str, en: &str, zh: &str) {
    let parsed: serde_json::Value = serde_json::from_str(body).expect("error body is JSON");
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

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn read_head(stream: &mut TcpStream) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let count = stream.read(&mut chunk).expect("read head");
        assert_ne!(count, 0, "connection ended before the head completed");
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
            return bytes;
        }
        assert!(bytes.len() < 1 << 20, "head exceeds 1 MiB");
    }
}

fn split_head(raw: &[u8]) -> (String, Vec<(String, String)>, usize) {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("head terminator");
    let head = std::str::from_utf8(&raw[..end]).expect("head is UTF-8");
    let mut lines = head.lines();
    let first = lines.next().expect("request/status line").to_string();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
        .collect();
    (first, headers, end + 4)
}

fn read_http_request(stream: &mut TcpStream) -> (String, Vec<(String, String)>, Vec<u8>) {
    let raw = read_head(stream);
    let (first, headers, body_start) = split_head(&raw);
    let length: usize = header(&headers, "content-length")
        .unwrap_or("0")
        .parse()
        .expect("content-length parses");
    assert!(length < 8 << 20, "test request exceeds 8 MiB");
    let mut body = raw[body_start..].to_vec();
    while body.len() < length {
        let mut chunk = [0_u8; 4096];
        let count = stream.read(&mut chunk).expect("read body");
        assert_ne!(count, 0, "connection ended before the body completed");
        body.extend_from_slice(&chunk[..count]);
    }
    (first, headers, body)
}

fn read_http_response(stream: &mut TcpStream) -> HttpResponse {
    let raw = read_head(stream);
    let (first, headers, body_start) = split_head(&raw);
    let status: u16 = first
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("status parses");
    let length: usize = header(&headers, "content-length")
        .expect("responses carry content-length")
        .parse()
        .expect("content-length parses");
    let mut body = raw[body_start..].to_vec();
    while body.len() < length {
        let mut chunk = [0_u8; 65536];
        let count = stream.read(&mut chunk).expect("read body");
        assert_ne!(count, 0, "connection ended before the body completed");
        body.extend_from_slice(&chunk[..count]);
    }
    (status, headers, body)
}

fn post_gateway(
    addr: SocketAddr,
    path: &str,
    token: Option<&str>,
    extra: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    post_host(addr, path, None, token, extra, body)
}

fn post_host(
    addr: SocketAddr,
    path: &str,
    host: Option<&str>,
    token: Option<&str>,
    extra: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    let mut stream = TcpStream::connect_timeout(&addr, IO_TIMEOUT).expect("connect gateway");
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    let mut head = format!(
        "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        host.unwrap_or(&addr.to_string()),
        body.len()
    );
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    read_http_response(&mut stream)
}

fn post_chat(addr: SocketAddr, token: Option<&str>) -> HttpResponse {
    post_gateway(addr, "/v1/chat/completions", token, &[], &chat_request())
}

fn get_gateway(addr: SocketAddr, path: &str, token: Option<&str>) -> HttpResponse {
    let mut stream = TcpStream::connect_timeout(&addr, IO_TIMEOUT).expect("connect gateway");
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    let mut head = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    read_http_response(&mut stream)
}

fn gateway_config_anthropic(upstream: SocketAddr) -> wefton_gateway::config::Config {
    toml::from_str(&format!(
        "[server]\nhost='127.0.0.1'\nport=0\napi_keys=['placeholder-replaced-by-host']\n\
         [[providers]]\nname='upstream'\nenabled=true\nbase_url='http://{upstream}/v1/'\n\
         api_key='stub-upstream-key'\nmodels=['upstream-messages']\napi='anthropic'\n\
         [virtual_models]\nroute=[{{provider='upstream',model='upstream-messages'}}]\n"
    ))
    .unwrap()
}

fn gateway_config(
    upstream: SocketAddr,
    upstream_model: &str,
    server_extra: &str,
) -> wefton_gateway::config::Config {
    toml::from_str(&format!(
        "[server]\nhost='127.0.0.1'\nport=0\napi_keys=['placeholder-replaced-by-host']\n{server_extra}\
         [[providers]]\nname='upstream'\nenabled=true\nbase_url='http://{upstream}/v1/'\n\
         api_key='stub-upstream-key'\nmodels=['{upstream_model}']\n[virtual_models]\n\
         route=[{{provider='upstream',model='{upstream_model}'}}]\n"
    ))
    .unwrap()
}

struct Expectation {
    path: &'static str,
    check: CheckRequest,
    body: serde_json::Value,
}

fn stub_upstream(expectations: Vec<Expectation>) -> (SocketAddr, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let handle = std::thread::spawn(move || {
        let mut expectations = expectations;
        while !expectations.is_empty() {
            let deadline = Instant::now() + ACCEPT_DEADLINE;
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "stub upstream accept timed out");
                        std::thread::yield_now();
                    }
                    Err(error) => panic!("stub upstream accept failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
            stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
            let (first, headers, body) = read_http_request(&mut stream);
            let expected = expectations.remove(0);
            assert!(
                first.starts_with(&format!("POST {} ", expected.path)),
                "unexpected stub request: {first}"
            );
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            (expected.check)(&headers, &json);
            let text = expected.body.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
        }
    });
    (addr, handle)
}

fn chat_body(model: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "stub-chat",
        "object": "chat.completion",
        "model": model,
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "stub-ok"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 3, "completion_tokens": 2},
    })
}

fn messages_body(model: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "msg_stub",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": [{"type": "text", "text": "stub-ok"}],
        "usage": {"input_tokens": 3, "output_tokens": 2},
    })
}

fn chat_request() -> Vec<u8> {
    serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}]})
        .to_string()
        .into_bytes()
}

fn messages_request() -> Vec<u8> {
    serde_json::json!({"model":"route","max_tokens":8,"messages":[{"role":"user","content":"hello"}]})
        .to_string()
        .into_bytes()
}

fn gateway_addr(gateway: &LaunchedGateway) -> SocketAddr {
    format!("127.0.0.1:{}", gateway.port()).parse().unwrap()
}

fn assert_port_released(addr: SocketAddr, context: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let last: String = match TcpListener::bind(addr) {
            Ok(listener) => {
                drop(listener);
                match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
                    Err(_) => return,
                    Ok(_) => "connect unexpectedly succeeded".to_string(),
                }
            }
            Err(error) => format!("rebind failed: {error:?}"),
        };
        assert!(
            Instant::now() < deadline,
            "{context}: port {addr} never released ({last})"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

use super::acc_gateway_residue as residue;

static GATEWAY_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    GATEWAY_SERIAL
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

// Isolate process-wide snapshots from unrelated parallel integration tests.
fn run_residue_test_in_own_process(name: &str) -> bool {
    const MARKER: &str = "WEFTON_RESIDUE_TEST_CHILD";
    if std::env::var_os(MARKER).is_some() {
        return false;
    }
    let mut child = wefton_testkit::command_from(std::env::current_exe().expect("test executable"))
        .args(["--exact", name, "--nocapture"])
        .env(MARKER, "1")
        .spawn()
        .expect("start isolated residue test");
    let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(status) = child.try_wait().expect("wait for residue test") {
            assert!(status.success(), "isolated residue test failed: {status}");
            return true;
        }
        if Instant::now() >= deadline {
            child.kill().expect("stop timed-out residue test");
            let _ = child.wait();
            panic!("isolated residue test timed out");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn start_dead(host: &GatewayHost) -> LaunchedGateway {
    let dead: SocketAddr = "127.0.0.1:9".parse().unwrap();
    host.start(gateway_config(dead, "unused", ""))
        .expect("start")
}

#[test]
fn embedded_gateway_serves_chat_and_enforces_token() {
    if run_residue_test_in_own_process(
        "acc_gateway_host::embedded_gateway_serves_chat_and_enforces_token",
    ) {
        return;
    }
    let _serial = serial_guard();
    let before = residue::snapshot();
    let (upstream_addr, stub) = stub_upstream(vec![Expectation {
        path: "/v1/chat/completions",
        check: Box::new(|headers, json| {
            assert_eq!(
                header(headers, "authorization"),
                Some("Bearer stub-upstream-key")
            );
            assert_eq!(json["model"], "upstream-chat");
            assert_eq!(json["messages"][0]["content"], "hello");
        }),
        body: chat_body("upstream-chat"),
    }]);
    let host = GatewayHost::new().expect("host");
    let mut gateway = host
        .start(gateway_config(upstream_addr, "upstream-chat", ""))
        .expect("start");
    assert!(gateway.endpoint().starts_with("http://127.0.0.1:"));
    assert_ne!(gateway.port(), 0);
    assert!(gateway.token().len() >= 32, "token carries 256 bits");
    assert!(gateway.running());
    let addr = gateway_addr(&gateway);
    let port = gateway.port();
    let during = residue::snapshot();
    residue::assert_probe_sees_gateway(&during, port);

    let (status, headers, body) = post_chat(addr, Some(gateway.token()));
    assert_eq!(status, 200);
    let served: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(served["model"], "upstream-chat");
    let request_id = header(&headers, "x-request-id")
        .expect("request id")
        .to_string();
    assert!(
        request_id.starts_with("wefton-gw-"),
        "request id: {request_id}"
    );

    let (status, _, body) = post_chat(addr, None);
    assert_eq!(status, 401);
    let unauthorized = String::from_utf8(body).unwrap();
    assert_bilingual_gateway_error(
        &unauthorized,
        "gateway_unauthorized",
        "Missing or invalid API key",
        "缺少或無效的金鑰",
    );
    let (status, _, _) = post_chat(addr, Some("wrong-token"));
    assert_eq!(status, 401);

    gateway.stop().expect("stop");
    assert!(!gateway.running());
    stub.join().expect("stub served the chat request");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let after = residue::snapshot();
        match residue::check_no_residue(&before, &during, &after, port) {
            residue::Verdict::Clean => break,
            residue::Verdict::Leaked(detail) => panic!("{detail}"),
            residue::Verdict::Unstable => {
                assert!(
                    Instant::now() < deadline,
                    "listener churn never settled within 60 seconds"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[test]
fn embedded_gateway_serves_anthropic_messages_and_enforces_token() {
    let _serial = serial_guard();
    let (upstream_addr, stub) = stub_upstream(vec![Expectation {
        path: "/v1/messages",
        check: Box::new(|headers, json| {
            assert_eq!(header(headers, "x-api-key"), Some("stub-upstream-key"));
            assert_eq!(json["model"], "upstream-messages");
        }),
        body: messages_body("upstream-messages"),
    }]);
    let host = GatewayHost::new().expect("host");
    let mut gateway = host
        .start(gateway_config_anthropic(upstream_addr))
        .expect("start");
    let addr = gateway_addr(&gateway);
    let (status, _, body) = post_gateway(
        addr,
        "/v1/messages",
        Some(gateway.token()),
        &[],
        &messages_request(),
    );
    assert_eq!(status, 200);
    let served: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(served["model"], "upstream-messages");
    let (status, _, body) = post_gateway(addr, "/v1/messages", None, &[], &messages_request());
    assert_eq!(status, 401);
    let denied = String::from_utf8(body).unwrap();
    assert_bilingual_anthropic_error(
        &denied,
        "gateway_unauthorized",
        "Missing or invalid API key",
        "缺少或無效的金鑰",
    );
    let (status, _, _) = post_gateway(
        addr,
        "/v1/messages",
        Some("wrong-token"),
        &[],
        &messages_request(),
    );
    assert_eq!(status, 401);
    gateway.stop().expect("stop");
    stub.join().expect("stub served the messages request");
}

#[test]
fn embedded_gateway_stop_releases_the_port_and_drop_stops_too() {
    let _serial = serial_guard();
    let host = GatewayHost::new().expect("host");
    let dead: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let mut gateway = host
        .start(gateway_config(dead, "unused", ""))
        .expect("start");
    let addr = gateway_addr(&gateway);
    TcpStream::connect_timeout(&addr, IO_TIMEOUT).expect("listener accepts while running");
    gateway.stop().expect("stop");
    assert_port_released(addr, "stop releases the port");

    let dropped = start_dead(&host);
    let addr = gateway_addr(&dropped);
    drop(dropped);
    assert_port_released(addr, "dropping the guard releases the port");
}

#[test]
fn embedded_gateway_leaves_no_child_process_or_listener() {
    if run_residue_test_in_own_process(
        "acc_gateway_host::embedded_gateway_leaves_no_child_process_or_listener",
    ) {
        return;
    }
    let _serial = serial_guard();
    for _ in 1..=10 {
        let before = residue::snapshot();
        let host = GatewayHost::new().expect("host");
        let mut gateway = start_dead(&host);
        let port = gateway.port();
        let during = residue::snapshot();
        residue::assert_probe_sees_gateway(&during, port);
        gateway.stop().expect("stop");
        let mut after = residue::snapshot();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !after.children.is_subset(&before.children) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            after = residue::snapshot();
        }
        match residue::check_no_residue(&before, &during, &after, port) {
            residue::Verdict::Clean => return,
            residue::Verdict::Leaked(detail) => panic!("{detail}"),
            residue::Verdict::Unstable => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        }
    }
    panic!("listener churn never settled across 10 launches");
}

#[test]
fn embedded_gateway_second_launch_gets_a_different_token_and_port() {
    let _serial = serial_guard();
    let host = GatewayHost::new().expect("host");
    let mut first = start_dead(&host);
    let mut second = start_dead(&host);
    assert_ne!(first.token(), second.token());
    assert_ne!(first.port(), second.port());
    assert_ne!(first.endpoint(), second.endpoint());
    let first_addr = gateway_addr(&first);
    let second_addr = gateway_addr(&second);
    first.stop().expect("stop first");
    second.stop().expect("stop second");
    assert_port_released(first_addr, "first port released");
    assert_port_released(second_addr, "second port released");
}

#[test]
fn embedded_gateway_stop_is_idempotent() {
    let _serial = serial_guard();
    let host = GatewayHost::new().expect("host");
    let mut gateway = start_dead(&host);
    gateway.stop().expect("first stop");
    gateway.stop().expect("second stop is Ok");
}

#[test]
fn embedded_gateway_stop_is_bounded_with_an_open_stream() {
    if run_residue_test_in_own_process(
        "acc_gateway_host::embedded_gateway_stop_is_bounded_with_an_open_stream",
    ) {
        return;
    }
    let _serial = serial_guard();
    let before = residue::snapshot();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stub = std::thread::spawn(move || {
        let deadline = Instant::now() + ACCEPT_DEADLINE;
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "stream stub accept timed out");
                    std::thread::yield_now();
                }
                Err(error) => panic!("stream stub accept failed: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
        let (first, _, body) = read_http_request(&mut stream);
        assert!(first.starts_with("POST /v1/chat/completions "));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()["stream"],
            true
        );
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
            .unwrap();
        for _ in 0..3600 {
            if stream.write_all(b"7\r\n: ping\n\r\n").is_err() {
                return;
            }
            if stream.flush().is_err() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });

    let host = GatewayHost::new().expect("host");
    let mut gateway = host
        .start(gateway_config(
            upstream_addr,
            "upstream-chat",
            "shutdown_timeout_secs=2\n",
        ))
        .expect("start");
    let addr = gateway_addr(&gateway);
    let port = gateway.port();
    let during = residue::snapshot();
    residue::assert_probe_sees_gateway(&during, port);
    let token = gateway.token().to_string();
    let (open_tx, open_rx) = std::sync::mpsc::channel::<()>();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut stream = TcpStream::connect_timeout(&addr, IO_TIMEOUT).expect("connect");
        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
        let body = serde_json::json!({"model":"route","stream":true,"messages":[{"role":"user","content":"hi"}]}).to_string();
        write!(
            stream,
            "POST /v1/chat/completions HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let raw = read_head(&mut stream);
        let (first, _, _) = split_head(&raw);
        assert!(first.contains("200"), "stream opened: {first}");
        open_tx.send(()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(120)))
            .unwrap();
        let mut tail = Vec::new();
        let mut chunk = [0_u8; 4096];
        let outcome = loop {
            match stream.read(&mut chunk) {
                Ok(0) => break "closed".to_string(),
                Ok(count) => tail.extend_from_slice(&chunk[..count]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    break format!("read timed out: {error}");
                }
                Err(error) => break format!("read ended: {error}"),
            }
        };
        let _ = done_tx.send(outcome);
    });
    open_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("stream opens before stop");
    let started = Instant::now();
    gateway.stop().expect("stop cuts the open stream");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(60),
        "stop must stay bounded with an open stream, took {elapsed:?}"
    );
    assert_port_released(addr, "port released after bounded stop");
    let outcome = done_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("client socket ends while the stub remains open");
    assert!(
        outcome == "closed" || outcome.starts_with("read ended:"),
        "unexpected client outcome: {outcome}"
    );
    stub.join()
        .expect("stub exits once the gateway drops upstream");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let after = residue::snapshot();
        match residue::check_no_residue(&before, &during, &after, port) {
            residue::Verdict::Clean => break,
            residue::Verdict::Leaked(detail) => panic!("{detail}"),
            residue::Verdict::Unstable => {
                assert!(
                    Instant::now() < deadline,
                    "listener churn never settled within 60 seconds"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[test]
fn embedded_gateway_reload_keeps_the_token_and_reroutes() {
    let _serial = serial_guard();
    let (upstream_addr, stub) = stub_upstream(vec![
        Expectation {
            path: "/v1/chat/completions",
            check: Box::new(|_, json| assert_eq!(json["model"], "upstream-first")),
            body: chat_body("upstream-first"),
        },
        Expectation {
            path: "/v1/chat/completions",
            check: Box::new(|_, json| assert_eq!(json["model"], "upstream-second")),
            body: chat_body("upstream-second"),
        },
    ]);
    let host = GatewayHost::new().expect("host");
    let mut gateway = host
        .start(gateway_config(upstream_addr, "upstream-first", ""))
        .expect("start");
    let addr = gateway_addr(&gateway);
    let (status, _, body) = post_chat(addr, Some(gateway.token()));
    assert_eq!(status, 200);
    let served: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(served["model"], "upstream-first");

    gateway
        .reload(gateway_config(upstream_addr, "upstream-second", ""))
        .expect("reload");
    let (status, _, body) = post_chat(addr, Some(gateway.token()));
    assert_eq!(status, 200);
    let served: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(served["model"], "upstream-second");
    let (status, _, _) = post_chat(addr, Some("wrong-token"));
    assert_eq!(
        status, 401,
        "the launch token still guards every route after reload"
    );
    gateway.stop().expect("stop");
    stub.join().expect("stub served both generations");
}

#[test]
fn embedded_gateway_reload_refuses_invalid_config_and_keeps_serving() {
    let _serial = serial_guard();
    let (upstream_addr, stub) = stub_upstream(vec![Expectation {
        path: "/v1/chat/completions",
        check: Box::new(|_, json| assert_eq!(json["model"], "upstream-chat")),
        body: chat_body("upstream-chat"),
    }]);
    let host = GatewayHost::new().expect("host");
    let mut gateway = host
        .start(gateway_config(upstream_addr, "upstream-chat", ""))
        .expect("start");
    let text = "providers=[]\n[server]\nhost='127.0.0.1'\nport=0\n[virtual_models]\n";
    let bad: wefton_gateway::config::Config = toml::from_str(text).unwrap();
    let error = gateway.reload(bad).expect_err("invalid reload must fail");
    assert_eq!(reason_of(&error), "gateway_reload_failed");
    assert_eq!(
        error.details.get("cause"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "providers: At least one provider must be defined".into()
        ))
    );
    let addr = gateway_addr(&gateway);
    let (status, _, _) = post_chat(addr, Some(gateway.token()));
    assert_eq!(
        status, 200,
        "a failed reload keeps the previous configuration"
    );
    gateway.stop().expect("stop");
    stub.join().expect("stub served the survivor request");
}

#[test]
fn embedded_gateway_starts_from_rendered_provider_config() {
    let _serial = serial_guard();
    use wefton_model_rules::gateway_config::{GatewayConfig, GatewayProviderConfig};
    use wefton_model_rules::gateway_oxllm::{ProviderRow, ServerKnobs};
    let table = vec![
        ProviderRow {
            id: "prov-a".to_string(),
            base_url: "https://api-a.example.com/v1".to_string(),
            key_env: "PROV_A_API_KEY".to_string(),
            default_model: "model-a".to_string(),
            api: "openai".to_string(),
            compat_supports_store: None,
        },
        ProviderRow {
            id: "prov-b".to_string(),
            base_url: "https://api-b.example.com/v1".to_string(),
            key_env: "PROV_B_API_KEY".to_string(),
            default_model: "model-b".to_string(),
            api: "openai".to_string(),
            compat_supports_store: None,
        },
    ];
    let config = GatewayConfig {
        enabled: true,
        providers: vec![
            GatewayProviderConfig {
                provider_id: "prov-a".to_string(),
                model_id: "model-a".to_string(),
                per_provider_cap: None,
            },
            GatewayProviderConfig {
                provider_id: "prov-b".to_string(),
                model_id: "model-b".to_string(),
                per_provider_cap: None,
            },
        ],
        monthly_cap: None,
    };
    let present = vec!["PROV_A_API_KEY".to_string(), "PROV_B_API_KEY".to_string()];
    let text = wefton_model_rules::gateway_oxllm::render_oxllm_config(
        &table,
        &config,
        &present,
        &ServerKnobs::with_port(0),
    )
    .expect("rendered provider config");
    assert!(
        !text.to_ascii_lowercase().contains("oxllm"),
        "rendered gateway config mentions oxllm: {text}"
    );
    let parsed: wefton_gateway::config::Config =
        toml::from_str(&text).expect("the gateway parses the rendered config");
    parsed
        .validate()
        .expect("the gateway validates the rendered config");
    let host = GatewayHost::new().expect("host");
    let mut gateway = host
        .start(parsed)
        .expect("the host starts the rendered config");
    let addr = gateway_addr(&gateway);
    TcpStream::connect_timeout(&addr, IO_TIMEOUT).expect("listener accepts while running");
    gateway.stop().expect("stop");
    assert_port_released(addr, "port released after rendered-config launch");
}

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.clone(),
        other => panic!("reason detail is a string, got {other:?}"),
    }
}

fn zh_tw_of(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("message_zh_tw") {
        Some(wefton_foundation::core_error::JsonValue::String(text)) => text.clone(),
        other => panic!("message_zh_tw detail is a string, got {other:?}"),
    }
}

fn assert_bilingual(error: &wefton_foundation::core_error::WeftonError, reason: &str) {
    assert_eq!(reason_of(error), reason);
    assert!(!error.message.is_empty(), "English message is present");
    let zh = zh_tw_of(error);
    assert!(!zh.is_empty(), "zh-TW message is present");
    assert!(
        !zh.bytes().any(|b| b.is_ascii_alphabetic()),
        "no English interpolated into the zh-TW line: {zh}"
    );
}

#[test]
fn embedded_gateway_errors_are_bilingual_with_stable_codes() {
    let _serial = serial_guard();
    let host = GatewayHost::new().expect("host");
    let text = "providers=[]\n[server]\nhost='127.0.0.1'\nport=0\n[virtual_models]\n";
    let bad: wefton_gateway::config::Config = toml::from_str(text).unwrap();
    let error = host
        .start(bad)
        .expect_err("empty providers must fail validation");
    assert_bilingual(&error, "gateway_start_failed");
    // The person reads what is wrong, not only that something is.
    assert_eq!(
        error.message,
        "embedded model gateway failed to start: providers: At least one provider must be defined"
    );

    let dead: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let mut gateway = start_dead(&host);
    gateway.stop().expect("stop");
    let error = gateway
        .reload(gateway_config(dead, "unused", ""))
        .expect_err("reload after stop must fail");
    assert_bilingual(&error, "gateway_reload_failed");
}

#[test]
fn embedded_gateway_debug_redacts_the_token() {
    let _serial = serial_guard();
    let host = GatewayHost::new().expect("host");
    let mut gateway = start_dead(&host);
    let debug = format!("{gateway:?}");
    assert!(
        !debug.contains(gateway.token()),
        "Debug must redact the token: {debug}"
    );
    assert!(
        debug.contains("127.0.0.1"),
        "Debug keeps the endpoint: {debug}"
    );
    gateway.stop().expect("stop");
}

#[test]
fn embedded_gateway_has_no_network_reload_endpoint() {
    let _serial = serial_guard();
    let host = GatewayHost::new().expect("host");
    let mut gateway = start_dead(&host);
    let addr = gateway_addr(&gateway);
    for path in ["/reload", "/v1/reload", "/admin/reload", "/v1/admin/reload"] {
        let (status, _, _) = post_gateway(addr, path, Some(gateway.token()), &[], b"{}");
        assert_eq!(status, 404, "no network reload route at {path}");
    }
    let (status, _, _) = get_gateway(addr, "/reload", Some(gateway.token()));
    assert_eq!(status, 404);
    gateway.stop().expect("stop");
}

#[test]
fn embedded_gateway_user_visible_strings_have_no_oxllm() {
    let _serial = serial_guard();
    let (upstream_addr, stub) = stub_upstream(vec![Expectation {
        path: "/v1/chat/completions",
        check: Box::new(|_, _| {}),
        body: chat_body("upstream-chat"),
    }]);
    let host = GatewayHost::new().expect("host");
    let mut gateway = host
        .start(gateway_config(upstream_addr, "upstream-chat", ""))
        .expect("start");
    let addr = gateway_addr(&gateway);
    let mut corpus = Vec::new();

    let (status, _, body) = get_gateway(addr, "/v1/models", Some(gateway.token()));
    assert_eq!(status, 200);
    let listed = String::from_utf8(body).unwrap();
    assert!(listed.contains("wefton-virtual"), "models list: {listed}");
    corpus.push(listed);
    let (status, headers, body) = post_chat(addr, Some(gateway.token()));
    assert_eq!(status, 200);
    corpus.push(String::from_utf8(body).unwrap());
    for (name, value) in &headers {
        corpus.push(format!("{name}: {value}"));
    }
    let (_, _, body) = post_chat(addr, None);
    corpus.push(String::from_utf8(body).unwrap());
    let (_, _, body) = post_gateway(addr, "/no-such-route", Some(gateway.token()), &[], b"{}");
    corpus.push(String::from_utf8(body).unwrap());
    let (status, _, body) = post_host(
        addr,
        "/v1/chat/completions",
        Some("evil.example.com"),
        Some(gateway.token()),
        &[],
        &chat_request(),
    );
    assert_eq!(status, 403);
    let forbidden = String::from_utf8(body).unwrap();
    assert_bilingual_gateway_error(
        &forbidden,
        "gateway_forbidden_host",
        "Host must be a loopback address",
        "主機必須是回送位址",
    );
    corpus.push(forbidden);
    let oversize = vec![b'x'; wefton_gateway::MAX_REQUEST_BYTES + 1];
    let (status, _, body) = post_gateway(
        addr,
        "/v1/chat/completions",
        Some(gateway.token()),
        &[],
        &oversize,
    );
    assert_eq!(status, 413);
    let too_large = String::from_utf8(body).unwrap();
    assert_bilingual_gateway_error(
        &too_large,
        "gateway_payload_too_large",
        "Request body exceeds the size limit",
        "要求本文超出大小限制",
    );
    corpus.push(too_large);

    let text = "providers=[]\n[server]\nhost='127.0.0.1'\nport=0\n[virtual_models]\n";
    let bad: wefton_gateway::config::Config = toml::from_str(text).unwrap();
    let error = host.start(bad).expect_err("start fails");
    corpus.push(error.message.clone());
    corpus.push(zh_tw_of(&error));
    corpus.push(format!("{gateway:?}"));

    gateway.stop().expect("stop");
    stub.join().expect("stub served");
    for text in &corpus {
        assert!(
            !text.to_ascii_lowercase().contains("oxllm"),
            "user-visible text mentions oxllm: {text}"
        );
    }
}

fn workspace_crates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("crates")
}

fn read_tree(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(top) = stack.pop() {
        let entries =
            std::fs::read_dir(&top).unwrap_or_else(|e| panic!("read {}: {e}", top.display()));
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
                out.push((path, text));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn embedded_gateway_separate_binary_path_is_gone() {
    let _serial = serial_guard();
    let crates = workspace_crates();
    for gone in [
        "isolation-backends/src/gateway_launch.rs",
        "isolation-backends/src/gateway_launch_close_tests.rs",
        "isolation-backends/src/gateway_launch_retry_tests.rs",
        "isolation-backends/src/gateway_launch_sandbox_tests.rs",
        "isolation-backends/src/gateway_launch_tests.rs",
        "isolation-backends/src/gateway_stub.rs",
        "artifacts/src/gateway_artifact.rs",
        "artifacts/src/gateway_artifact_tests.rs",
        "artifacts/data/gateway_artifacts.json",
    ] {
        assert!(
            !crates.join(gone).exists(),
            "the separate-binary path is deleted: {gone}"
        );
    }
    let mut files = read_tree(&crates.join("isolation-backends").join("src"));
    files.extend(read_tree(&crates.join("artifacts").join("src")));
    files.extend(read_tree(&crates.join("artifacts").join("data")));
    for needle in [
        "\"serve\"",
        "--config",
        "/opt/oxllm",
        "gateway_artifacts",
        "gateway_artifact",
        "gateway_launch",
        "spawn_gateway_command",
        "gateway_mounts",
        "GUEST_BINARY_PATH",
    ] {
        for (path, text) in &files {
            assert!(
                !text.contains(needle),
                "{} still spawns the separate binary ({needle})",
                path.display()
            );
        }
    }
}

#[test]
fn embedded_gateway_uses_system_dns_and_spawns_no_process() {
    let _serial = serial_guard();
    let crates = workspace_crates();
    let files = read_tree(&crates.join("gateway").join("src"));
    assert!(!files.is_empty(), "gateway sources are scanned");
    for (path, text) in &files {
        let production: String = text
            .lines()
            .take_while(|line| !line.contains("#[cfg(test)]"))
            .collect::<Vec<_>>()
            .join("\n");
        for needle in [
            "udp_dns_lookup",
            "system_nameservers",
            "1.1.1.1",
            ".resolve(&",
            "std::process::Command",
            "Command::new",
            "tokio::process",
            "UdpSocket",
            "/reload",
            "/admin",
        ] {
            assert!(
                !production.contains(needle),
                "{} regressed toward pinned DNS, child processes or admin routes ({needle})",
                path.display()
            );
        }
    }
    let host_path = crates
        .join("wefton")
        .join("src")
        .join("app_entry")
        .join("gateway_host.rs");
    let host_source = std::fs::read_to_string(&host_path).expect("gateway host source");
    for needle in ["std::process::Command", "Command::new", "tokio::process"] {
        assert!(
            !host_source.contains(needle),
            "GatewayHost must stay in-process ({needle})"
        );
    }
}

#[test]
fn crgateway_01_eviction_preserves_ambiguity() {
    // Two tagged requests with a capacity-one log must stay unknown: the
    // survivor of an evicted turn is never exact, while a truly unique
    // tag still attributes.
    let chat = || Expectation {
        path: "/v1/chat/completions",
        check: Box::new(|_, json| {
            assert_eq!(json["model"], "upstream-chat");
        }),
        body: chat_body("upstream-chat"),
    };
    let (upstream_addr, stub) = stub_upstream(vec![chat(), chat(), chat()]);
    let host = GatewayHost::new().expect("host");
    let mut gateway = host
        .start(gateway_config(
            upstream_addr,
            "upstream-chat",
            "request_log_capacity=1\n",
        ))
        .expect("start");
    let addr = gateway_addr(&gateway);
    let token = gateway.token().to_string();
    let tag = wefton_gateway::routes::TURN_TAG_HEADER;
    for _ in 0..2 {
        let (status, _, _) = post_gateway(
            addr,
            "/v1/chat/completions",
            Some(&token),
            &[(tag, "T")],
            &chat_request(),
        );
        assert_eq!(status, 200);
    }
    assert_eq!(gateway.turn_usage("T", "acc"), None);
    let (status, _, _) = post_gateway(
        addr,
        "/v1/chat/completions",
        Some(&token),
        &[(tag, "U")],
        &chat_request(),
    );
    assert_eq!(status, 200);
    let exact = gateway
        .turn_usage("U", "acc")
        .expect("unique tag attributes");
    assert_eq!(exact.counters.input_count, Some(3));
    assert_eq!(exact.counters.output_count, Some(2));
    gateway.stop().expect("stop");
    stub.join().expect("stub upstream finished");
}
