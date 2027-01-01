//! The one fixed
//! User-Agent, and the row's single declared redirect (followed once, refused
//! everywhere else). Loopback http fixtures only; nothing touches the internet.

use super::{server::Server, stage::Stage};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;
use wefton_artifacts::http_transfer::{HttpAdapter, product_user_agent};
use wefton_execution_ports::http::HttpPort;

fn sri(bytes: &[u8]) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha512};
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}

enum Answer {
    Body(Vec<u8>),
    Redirect(String),
    Gated { expected: String, body: Vec<u8> },
}

struct Stub {
    url: String,
    port: u16,
    hits: Arc<AtomicUsize>,
    seen_ua: Arc<Mutex<Vec<Option<String>>>>,
    server: Server,
}

impl Stub {
    /// The allow-list entry for this stub: the transfer matches the full
    /// authority, port included.
    fn hosts(&self) -> Vec<String> {
        vec![format!("127.0.0.1:{}", self.port)]
    }
}

impl Stub {
    fn spawn(answer: Answer) -> Self {
        Self::with_start(answer, |_| {})
    }

    fn with_start(answer: Answer, start: impl FnOnce(&AtomicBool) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let hits = Arc::new(AtomicUsize::new(0));
        let seen_ua = Arc::new(Mutex::new(Vec::new()));
        let server = {
            let hits = hits.clone();
            let seen_ua = seen_ua.clone();
            Server::spawn(listener, start, move |socket, stop| {
                let request = super::support::read_request_with_start(socket, stop, |_| {
                    hits.fetch_add(1, Ordering::SeqCst);
                });
                let Ok(buf) = request else {
                    return;
                };
                let head = String::from_utf8_lossy(&buf).into_owned();
                let mut agents = head.lines().filter_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("user-agent")
                        .then(|| value.trim().to_owned())
                });
                let agent = agents.next().filter(|_| agents.next().is_none());
                seen_ua.lock().unwrap().push(agent.clone());
                match &answer {
                    Answer::Body(body) => {
                        let _ = socket.write_all(
                                        format!(
                                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            body.len()
                                        )
                                        .as_bytes(),
                                    );
                        let _ = socket.write_all(body);
                    }
                    Answer::Redirect(target) => {
                        let _ = socket.write_all(
                                        format!(
                                            "HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\nLocation: {target}\r\n\r\n"
                                        )
                                        .as_bytes(),
                                    );
                    }
                    Answer::Gated { expected, body } => {
                        if agent.as_deref() == Some(expected.as_str()) {
                            let _ = socket.write_all(
                                            format!(
                                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                                body.len()
                                            )
                                            .as_bytes(),
                                        );
                            let _ = socket.write_all(body);
                        } else {
                            let _ = socket.write_all(
                                            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                        );
                        }
                    }
                }
            })
        };
        Self {
            server,
            url: format!("http://127.0.0.1:{port}/artifact"),
            port,
            hits,
            seen_ua,
        }
    }

    fn uas(&self) -> Vec<Option<String>> {
        self.seen_ua.lock().unwrap().clone()
    }
}

fn request(
    stub: &Stub,
    stage: &Stage,
    sri: Option<String>,
    declared: Option<String>,
) -> wefton_execution_ports::http::HttpTransferRequest {
    wefton_execution_ports::http::HttpTransferRequest {
        source_ref: stub.url.clone(),
        staging_destination: stage.stage.clone(),
        max_bytes: 1_000_000,
        expected_sha512_sri: sri,
        declared_redirect_host: declared,
        deadline: super::support::deadline(15_000),
    }
}

fn refused_reason(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

fn raw_get(port: u16, extra_headers: &str) -> String {
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        socket,
        "GET /artifact HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra_headers}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = Vec::new();
    socket.read_to_end(&mut out).unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn n01_user_agent_product() -> bool {
    // The exact header value the product sends on every artifact transfer.
    assert_eq!(product_user_agent(), "wefton/0.1.1");
    let gated = Stub::spawn(Answer::Gated {
        expected: "wefton/0.1.1".into(),
        body: b"abc".to_vec(),
    });
    let stage = Stage::new("ua");
    let result = HttpAdapter.transfer(&request(&gated, &stage, None, None));
    let result = result.expect("the product client carries the product UA");
    assert_eq!(std::fs::read(&result.staged_path).unwrap(), b"abc");
    assert_eq!(gated.hits.load(Ordering::SeqCst), 1);
    assert_eq!(gated.uas(), vec![Some("wefton/0.1.1".to_owned())]);
    // And the gate bites: no UA, or a wrong one, is refused.
    let port = gated.port;
    assert!(
        raw_get(port, "").starts_with("HTTP/1.1 403"),
        "missing UA served"
    );
    assert!(
        raw_get(port, "User-Agent: evil/1.0\r\n").starts_with("HTTP/1.1 403"),
        "wrong UA served"
    );
    true
}

pub(crate) fn n01_redirect_allowed() -> bool {
    for pinned in [false, true] {
        let body = b"redirect-target-bytes-0123456789".to_vec();
        let target = Stub::spawn(Answer::Body(body.clone()));
        let source = Stub::spawn(Answer::Redirect(target.url.clone()));
        let stage = Stage::new("allow");
        let sri = pinned.then(|| sri(&body));
        let req = request(&source, &stage, sri, Some("127.0.0.1".into()));
        let result = HttpAdapter
            .transfer_from_hosts(&req, &source.hosts(), None)
            .expect("the declared hop must be served");
        // The receipt still names the reviewed URL, with the final bytes.
        assert_eq!(result.source_ref, source.url);
        assert_eq!(result.bytes_written, body.len() as u64);
        assert_eq!(std::fs::read(&result.staged_path).unwrap(), body);
        std::fs::remove_file(&result.staged_path).unwrap();
        assert_eq!(source.hits.load(Ordering::SeqCst), 1);
        assert_eq!(target.hits.load(Ordering::SeqCst), 1);
        assert!(
            stage.leftovers().is_empty(),
            "leftovers: {:?}",
            stage.leftovers()
        );
    }
    true
}

pub(crate) fn n01_redirect_undeclared() -> bool {
    for pinned in [false, true] {
        let mut target = Stub::spawn(Answer::Body(b"must-not-be-contacted".to_vec()));
        let source = Stub::spawn(Answer::Redirect(target.url.clone()));
        let stage = Stage::new("undeclared");
        let sri = pinned.then(|| sri(b"must-not-be-contacted"));
        let req = request(&source, &stage, sri, Some("127.0.0.2".into()));
        let error = HttpAdapter
            .transfer_from_hosts(&req, &source.hosts(), None)
            .expect_err("an undeclared host must be refused");
        assert_eq!(refused_reason(&error), "http_redirect_refused");
        assert_eq!(target.server.finish(), 0, "target contacted");
        assert!(
            stage.leftovers().is_empty(),
            "leftovers: {:?}",
            stage.leftovers()
        );
    }
    // A row with no declaration refuses every redirect.
    let mut target = Stub::spawn(Answer::Body(b"must-not-be-contacted".to_vec()));
    let source = Stub::spawn(Answer::Redirect(target.url.clone()));
    let stage = Stage::new("nodecl");
    let req = request(&source, &stage, None, None);
    let error = HttpAdapter
        .transfer_from_hosts(&req, &source.hosts(), None)
        .expect_err("no declaration must refuse every redirect");
    assert_eq!(refused_reason(&error), "http_redirect_refused");
    assert_eq!(target.server.finish(), 0, "target contacted");
    assert!(stage.leftovers().is_empty());
    true
}

pub(crate) fn n01_redirect_second_hop() -> bool {
    for pinned in [false, true] {
        let mut sink = Stub::spawn(Answer::Body(b"must-not-be-contacted".to_vec()));
        let middle = Stub::spawn(Answer::Redirect(sink.url.clone()));
        let source = Stub::spawn(Answer::Redirect(middle.url.clone()));
        let stage = Stage::new("second");
        let sri = pinned.then(|| sri(b"one-hop-body"));
        let req = request(&source, &stage, sri, Some("127.0.0.1".into()));
        let error = HttpAdapter
            .transfer_from_hosts(&req, &source.hosts(), None)
            .expect_err("the second hop must be refused");
        assert_eq!(refused_reason(&error), "http_redirect_refused");
        assert_eq!(source.hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            middle.hits.load(Ordering::SeqCst),
            1,
            "first hop not followed"
        );
        assert_eq!(sink.server.finish(), 0, "second hop followed");
        assert!(
            stage.leftovers().is_empty(),
            "leftovers: {:?}",
            stage.leftovers()
        );
    }
    true
}

pub(crate) fn n01_redirect_private_target() -> bool {
    // Refused before any connection is attempted: no listener exists there.
    let source = Stub::spawn(Answer::Redirect("http://10.0.0.1:9/x".into()));
    let stage = Stage::new("private");
    let req = request(&source, &stage, None, Some("10.0.0.1".into()));
    let error = HttpAdapter
        .transfer_from_hosts(&req, &source.hosts(), None)
        .expect_err("a private target must be refused");
    assert_eq!(refused_reason(&error), "http_redirect_refused");
    assert_eq!(source.hits.load(Ordering::SeqCst), 1);
    assert!(stage.leftovers().is_empty());
    true
}

#[test]
fn partial_requests_count_as_contact_without_a_reply() {
    let target = Stub::spawn(Answer::Body(b"unused".to_vec()));
    let source = super::support::Fixture::new(200, 0, false, false);
    for port in [target.port, source.port] {
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        socket
            .write_all(b"GET /artifact HTTP/1.1\r\nHost: 127.0.0.1\r\n")
            .unwrap();
        socket.shutdown(std::net::Shutdown::Write).unwrap();
        let mut reply = Vec::new();
        socket.read_to_end(&mut reply).unwrap();
        assert!(reply.is_empty());
    }
    assert_eq!(target.hits.load(Ordering::SeqCst), 1);
    assert_eq!(source.requests.load(Ordering::SeqCst), 1);
    assert!(target.uas().is_empty());
}

#[test]
fn pmg43_refusal_observes_pending_contacts() {
    let mut target = Stub::with_start(Answer::Body(Vec::new()), |stop| {
        while !stop.load(Ordering::SeqCst) {
            thread::park_timeout(Duration::from_millis(1));
        }
    });
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", target.port)).unwrap();
    socket.write_all(b"GET /artifact ").unwrap();
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(target.server.finish(), 1);
    assert_eq!(target.hits.load(Ordering::SeqCst), 1);
    assert!(target.uas().is_empty());
    let mut fixture = super::support::Fixture::new(200, 0, false, false);
    for port in [fixture.port, fixture.sink_port] {
        let socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket.shutdown(std::net::Shutdown::Write).unwrap();
    }
    assert_eq!(fixture.finish(), (1, 1));
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 0);
}

#[test]
fn pmg43_single_user_agent() {
    let stub = Stub::spawn(Answer::Gated {
        expected: product_user_agent(),
        body: b"abc".to_vec(),
    });
    let good = "User-Agent: wefton/0.1.1\r\n";
    let bad = "uSeR-aGeNt: other\r\n";
    for extra in [
        format!("{good}{bad}"),
        format!("{bad}{good}"),
        good.repeat(2),
    ] {
        assert!(raw_get(stub.port, &extra).starts_with("HTTP/1.1 403"));
    }
}
