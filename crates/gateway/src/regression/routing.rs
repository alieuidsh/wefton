//! Routing behind one model name: failover, compat-as-data, usage honesty.
use super::*;
use axum::body::Bytes;

mod accounting;
mod admission;
mod budget_failover;
mod busy;
mod failover;
mod interruption;
mod large_events;
mod provider_faults;
mod redaction;
mod stored_context;
mod stream_faults;
mod stream_frames;
mod stream_masking;
mod transport;
mod usage_reports;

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

const NO_SUCH_MODEL: &str =
    r#"{"error":{"message":"m is not a valid model ID","code":400},"user_id":"user_made_up"}"#;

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
