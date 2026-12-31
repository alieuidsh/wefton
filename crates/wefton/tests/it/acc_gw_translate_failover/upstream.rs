const IO_TIMEOUT: Duration = Duration::from_secs(60);
const STUB_DEADLINE: Duration = Duration::from_secs(60);

type HttpResponse = (u16, Vec<(String, String)>, Vec<u8>);

#[derive(Debug, Clone)]
struct CapturedRequest {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// A canned upstream: records every request, answers from the responder.
/// The thread runs until `stop`; it never panics on unexpected input, so
/// every assertion runs in the test thread with a clear message.
struct CannedUpstream {
    addr: SocketAddr,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
    shutdown: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

type Responder = Arc<dyn Fn(&str, &[u8]) -> (u16, Vec<u8>, &'static str) + Send + Sync>;

fn json_responder(status: u16, body: serde_json::Value) -> Responder {
    Arc::new(move |_, _| (status, body.to_string().into_bytes(), "application/json"))
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

impl CannedUpstream {
    fn start(responder: Responder) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let captured_handler = captured.clone();
        let shutdown_handler = shutdown.clone();
        let thread = std::thread::spawn(move || {
            let started = Instant::now();
            loop {
                if shutdown_handler.load(Ordering::Relaxed) {
                    return;
                }
                assert!(
                    Instant::now() - started < STUB_DEADLINE,
                    "canned upstream deadline exceeded"
                );
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
                        stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
                        let (first, headers, body) = read_http_request(&mut stream);
                        let path = first
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or_default()
                            .to_string();
                        captured_handler.lock().unwrap().push(CapturedRequest {
                            path: path.clone(),
                            headers,
                            body: body.clone(),
                        });
                        let (status, reply, content_type) = responder(&path, &body);
                        // Writes are fallible: the gateway may time out and
                        // close early (deadline tests), which must not fail
                        // the harness.
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            status_text(status),
                            reply.len(),
                        );
                        let _ = stream.write_all(&reply);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("canned upstream accept failed: {error}"),
                }
            }
        });
        Self {
            addr,
            captured,
            shutdown,
            thread: Some(thread),
        }
    }

    fn requests(&self) -> Vec<CapturedRequest> {
        self.captured.lock().unwrap().clone()
    }

    fn count(&self) -> usize {
        self.captured.lock().unwrap().len()
    }

    fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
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
    assert!(
        header(&headers, "transfer-encoding").is_none(),
        "expected a content-length response, got chunked"
    );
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

/// Read a `Transfer-Encoding: chunked` response (gateway SSE streams).
fn read_chunked_response(stream: &mut TcpStream) -> HttpResponse {
    let raw = read_head(stream);
    let (first, headers, body_start) = split_head(&raw);
    let status: u16 = first
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("status parses");
    assert_eq!(
        header(&headers, "transfer-encoding"),
        Some("chunked"),
        "streaming responses are chunked"
    );
    let mut buffered: Vec<u8> = raw[body_start..].to_vec();
    let mut body = Vec::new();
    let mut chunk = [0_u8; 65536];
    macro_rules! fill {
        ($need:expr) => {
            while buffered.len() < $need {
                let count = stream.read(&mut chunk).expect("read chunk");
                assert_ne!(count, 0, "connection ended inside a chunk");
                buffered.extend_from_slice(&chunk[..count]);
            }
        };
    }
    loop {
        loop {
            if buffered.windows(2).position(|w| w == b"\r\n").is_some() {
                break;
            }
            let need = buffered.len() + 1;
            fill!(need);
        }
        let end = buffered
            .windows(2)
            .position(|w| w == b"\r\n")
            .expect("chunk size line");
        let line = std::str::from_utf8(&buffered[..end]).expect("chunk size is ASCII");
        let size = usize::from_str_radix(line.split(';').next().unwrap().trim(), 16)
            .expect("chunk size parses");
        buffered.drain(..end + 2);
        if size == 0 {
            fill!(2);
            break;
        }
        assert!(body.len() + size < 8 << 20, "stream exceeds 8 MiB");
        fill!(size + 2);
        body.extend_from_slice(&buffered[..size]);
        buffered.drain(..size + 2);
    }
    (status, headers, body)
}

fn post_raw(addr: SocketAddr, path: &str, token: &str, body: &[u8]) -> TcpStream {
    let mut stream = TcpStream::connect_timeout(&addr, IO_TIMEOUT).expect("connect gateway");
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\n\r\n",
        body.len(),
    )
    .unwrap();
    stream.write_all(body).unwrap();
    stream
}

fn post_gateway(addr: SocketAddr, path: &str, token: &str, body: &[u8]) -> HttpResponse {
    let mut stream = post_raw(addr, path, token, body);
    read_http_response(&mut stream)
}

fn post_gateway_stream(addr: SocketAddr, path: &str, token: &str, body: &[u8]) -> HttpResponse {
    let mut stream = post_raw(addr, path, token, body);
    read_chunked_response(&mut stream)
}

struct ProviderSpec {
    name: String,
    addr: SocketAddr,
    api: String,
    model: String,
}

fn gateway_config(
    providers: &[ProviderSpec],
    targets: &[(&str, &str)],
    server_extra: &str,
) -> wefton_gateway::config::Config {
    let mut text = format!(
        "[server]\nhost='127.0.0.1'\nport=0\napi_keys=['placeholder-replaced-by-host']\n{server_extra}\n"
    );
    for provider in providers {
        text.push_str(&format!(
            "[[providers]]\nname='{}'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='canned-key'\nmodels=['{}']\napi='{}'\n",
            provider.name, provider.addr, provider.model, provider.api,
        ));
    }
    text.push_str("[virtual_models]\nroute=[");
    for (provider, model) in targets {
        text.push_str(&format!("{{provider='{provider}',model='{model}'}},"));
    }
    text.push_str("]\n");
    toml::from_str(&text).unwrap()
}

fn launch(config: wefton_gateway::config::Config) -> (GatewayHost, LaunchedGateway) {
    let host = GatewayHost::new().unwrap();
    let gateway = host.start(config).unwrap();
    // The token dance is the GW-1 contract: placeholder in, fresh token out.
    assert!(!gateway.token().is_empty());
    (host, gateway)
}

fn gateway_addr(gateway: &LaunchedGateway) -> SocketAddr {
    format!("127.0.0.1:{}", gateway.port()).parse().unwrap()
}

fn assert_no_english_in_zh(translated: &str, reason: &str) {
    assert!(
        !translated.is_empty(),
        "zh-TW message is present for {reason}"
    );
    assert!(
        !translated.bytes().any(|b| b.is_ascii_alphabetic()),
        "no English interpolated into the zh-TW line: {translated}"
    );
}

/// Parse SSE `data:` payloads, keeping `[DONE]` as a string marker.
fn sse_frames(body: &[u8]) -> Vec<serde_json::Value> {
    let text = String::from_utf8_lossy(body).into_owned();
    let mut frames = Vec::new();
    for line in text.lines() {
        if let Some(payload) = line.strip_prefix("data:") {
            let payload = payload.strip_prefix(' ').unwrap_or(payload);
            if payload == "[DONE]" {
                frames.push(serde_json::Value::String("[DONE]".into()));
            } else {
                frames.push(serde_json::from_str(payload).expect("stream frame is JSON"));
            }
        }
    }
    frames
}

fn anthropic_text_reply(model: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "msg_canned",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 11, "output_tokens": 3},
    })
}

fn openai_text_reply(model: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "chatcmpl_canned",
        "object": "chat.completion",
        "created": 1,
        "model": model,
        "choices": [{"index": 0,
            "message": {"role": "assistant", "content": text},
            "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16},
    })
}

fn anthropic_tool_reply() -> serde_json::Value {
    serde_json::json!({
        "id": "msg_canned_tool",
        "type": "message",
        "role": "assistant",
        "model": "up-a",
        "content": [{"type": "tool_use", "id": "call_9",
            "name": "get_weather", "input": {"city": "Taipei"}}],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 20, "output_tokens": 6},
    })
}

fn openai_tool_reply() -> serde_json::Value {
    serde_json::json!({
        "id": "chatcmpl_canned_tool",
        "object": "chat.completion",
        "created": 1,
        "model": "up-o",
        "choices": [{"index": 0,
            "message": {"role": "assistant", "content": serde_json::Value::Null,
                "tool_calls": [{"id": "call_7", "type": "function",
                    "function": {"name": "get_weather",
                        "arguments": "{\"city\":\"Taipei\"}"}}]},
            "finish_reason": "tool_calls"}],
        "usage": {"prompt_tokens": 21, "completion_tokens": 7, "total_tokens": 28},
    })
}

fn provider(name: &str, addr: SocketAddr, api: &str, model: &str) -> ProviderSpec {
    ProviderSpec {
        name: name.to_string(),
        addr,
        api: api.to_string(),
        model: model.to_string(),
    }
}
