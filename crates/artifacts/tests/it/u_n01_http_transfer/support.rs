use super::{server::Server, stage::Stage};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::turn_contract::{CancellationRequest, CancellationState};
use wefton_execution_ports::http::{HttpPort, HttpTransferRequest, HttpTransferResult};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(crate) const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
#[cfg(unix)]
pub(crate) const ABC_SRI: &str = "sha512-3a81oZNherrMQXNJriBBMRLm+k6JqX6iCp7u5ktV05ohkpkqJ0/BqDa6PCOj/uu9RU1EI2Q86A4qmslPpUyknw==";

// TCP reads may split a request at any byte, including inside a header.
pub(crate) fn read_request(reader: &mut impl Read) -> std::io::Result<Vec<u8>> {
    read_request_with_start(reader, &AtomicBool::new(false), |_| {})
}

// Refusal tests must detect contact even if the peer stops mid-header.
pub(crate) fn read_request_with_start(
    reader: &mut impl Read,
    stop: &AtomicBool,
    on_start: impl FnMut(u8),
) -> std::io::Result<Vec<u8>> {
    let started = Instant::now();
    read_until(reader, on_start, || {
        !stop.load(Ordering::Acquire) && started.elapsed() < Duration::from_secs(60)
    })
}

fn read_until(
    reader: &mut impl Read,
    mut on_start: impl FnMut(u8),
    keep_reading: impl Fn() -> bool,
) -> std::io::Result<Vec<u8>> {
    use std::io::ErrorKind;
    let mut request = Vec::new();
    let mut buf = [0; 4096];
    while request.len() < 65_536 {
        // Account for the first byte even on a connection queued at shutdown.
        let n = match reader.read(&mut buf) {
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) =>
            {
                if !keep_reading() {
                    return Err(e);
                }
                continue;
            }
            result => result?,
        };
        if n == 0 {
            break;
        }
        if request.is_empty() {
            on_start(buf[0]);
        }
        if !keep_reading() {
            return Err(ErrorKind::TimedOut.into());
        }
        request.extend_from_slice(&buf[..n]);
        if request[0] == 0x16 || request.windows(4).any(|w| w == b"\r\n\r\n") {
            return Ok(request);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "incomplete HTTP request",
    ))
}

#[test]
fn fragmented_request_headers_are_read_completely() {
    struct Fragmented<'a>(&'a [u8]);
    impl Read for Fragmented<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.len().min(buf.len()).min(3);
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let request = b"GET /artifact HTTP/1.1\r\nUser-Agent: wefton/0.1.0\r\nRange: bytes=2-\r\n\r\n";
    let result = read_request(&mut Fragmented(request)).unwrap();
    assert_eq!(result, request);
    assert_eq!(range_start(&result), Some(2));
}

fn range_start(head: &[u8]) -> Option<u64> {
    let lower = head.to_ascii_lowercase();
    let at = lower
        .windows(b"range:".len())
        .position(|w| w == b"range:")?;
    let line = lower[at + b"range:".len()..]
        .split(|b| *b == b'\r' || *b == b'\n')
        .next()?;
    std::str::from_utf8(line)
        .ok()?
        .trim()
        .strip_prefix("bytes=")?
        .strip_suffix('-')?
        .parse()
        .ok()
}

pub(crate) fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
    }
}
pub(crate) fn deadline(ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "n01".into(),
        phase: "download".into(),
        remaining_ms: ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}
#[derive(Default)]
pub(crate) struct Cancel {
    pub flag: AtomicBool,
    pub polls: AtomicUsize,
}
impl CancellationState for Cancel {
    fn is_cancelled(&self) -> bool {
        self.polls.fetch_add(1, Ordering::SeqCst);
        self.flag.load(Ordering::SeqCst)
    }
    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}

pub(crate) struct Fixture {
    paths: Stage,
    pub url: String,
    pub port: u16,
    pub sink_port: u16,
    pub requests: Arc<AtomicUsize>,

    pub tls: Arc<AtomicUsize>,
    source: Option<Server>,
    sink: Server,
}
impl std::ops::Deref for Fixture {
    type Target = Stage;
    fn deref(&self) -> &Stage {
        &self.paths
    }
}
impl Fixture {
    pub fn finish(&mut self) -> (usize, usize) {
        (
            self.source.as_mut().map_or(0, Server::finish),
            self.sink.finish(),
        )
    }
    pub fn new(status: u16, delay: u64, truncated: bool, close_source: bool) -> Self {
        Self::body(status, delay, truncated, close_source, b"abc", false, false)
    }
    #[cfg(unix)]
    pub fn pinned(truncate_first: bool, ignore_range: bool) -> Self {
        Self::body(200, 0, truncate_first, false, b"abc", false, ignore_range)
    }
    pub fn body(
        status: u16,
        delay: u64,
        truncated: bool,
        close_source: bool,
        body: &[u8],
        text: bool,
        ignore_range: bool,
    ) -> Self {
        let body = body.to_vec();
        let paths = Stage::new("transfer");
        let source = TcpListener::bind("127.0.0.1:0").unwrap();
        let sink = TcpListener::bind("127.0.0.1:0").unwrap();
        // A released ephemeral port can be claimed by another test before connect.
        // Binding port zero always allocates a different, nonzero listening port.
        let port = if close_source {
            0
        } else {
            source.local_addr().unwrap().port()
        };
        let sink_port = sink.local_addr().unwrap().port();
        let requests = Arc::new(AtomicUsize::new(0));
        let tls = Arc::new(AtomicUsize::new(0));
        let source = if close_source {
            drop(source);
            None
        } else {
            let requests = requests.clone();
            let tls_count = tls.clone();
            Some(Server::spawn(
                source,
                |_| {},
                move |socket, stop| {
                    let mut ordinal = 0;
                    let request = read_request_with_start(socket, stop, |first| {
                        if first == 0x16 {
                            tls_count.fetch_add(1, Ordering::SeqCst);
                        } else {
                            ordinal = requests.fetch_add(1, Ordering::SeqCst) + 1;
                        }
                    });
                    if let Ok(buf) = request {
                        if !buf.starts_with(b"GET /artifact ") {
                            return;
                        }
                        let start = range_start(&buf)
                            .filter(|_| !ignore_range)
                            .filter(|at| (*at as usize) < body.len());
                        let (reply, range, payload) = match start {
                            Some(at) => {
                                let rest = &body[at as usize..];
                                (
                                    206,
                                    format!(
                                        "Content-Range: bytes {at}-{}/{}\r\n",
                                        body.len() - 1,
                                        body.len()
                                    ),
                                    rest,
                                )
                            }
                            None => (status, String::new(), &body[..]),
                        };
                        let length = if reply == 204 {
                            String::new()
                        } else {
                            format!("Content-Length: {}\r\n", payload.len())
                        };
                        let content_type = if text {
                            "text/plain"
                        } else {
                            "application/octet-stream"
                        };
                        let headers = format!(
                            "HTTP/1.1 {reply} Status\r\n{length}{range}Content-Type: {content_type}\r\nConnection: close\r\nLocation: http://127.0.0.1:{sink_port}/redirect-target\r\n\r\n"
                        );
                        let _ = socket.write_all(headers.as_bytes());
                        let _ = socket.flush();
                        let delay_until = Instant::now() + Duration::from_millis(delay);
                        while !stop.load(Ordering::SeqCst) {
                            let remaining = delay_until.saturating_duration_since(Instant::now());
                            if remaining.is_zero() {
                                break;
                            }
                            thread::park_timeout(remaining);
                        }
                        if !stop.load(Ordering::SeqCst) {
                            let _ =
                                socket.write_all(if truncated && ordinal == 1 && start.is_none() {
                                    &body[..2]
                                } else {
                                    payload
                                });
                        }
                    }
                },
            ))
        };
        let sink = Server::spawn(sink, |_| {}, |_, _| {});
        Self {
            paths,
            source,
            sink,
            url: format!("http://127.0.0.1:{port}/artifact"),
            port,
            sink_port,
            requests,
            tls,
        }
    }
    pub fn request(&self, max_bytes: u64, ms: u64) -> HttpTransferRequest {
        HttpTransferRequest {
            source_ref: self.url.clone(),
            staging_destination: self.stage.clone(),
            max_bytes,
            expected_sha512_sri: None,
            declared_redirect_host: None,
            deadline: deadline(ms),
        }
    }
    #[cfg(unix)]
    pub fn request_pinned(&self, max_bytes: u64, ms: u64) -> HttpTransferRequest {
        let mut request = self.request(max_bytes, ms);
        request.expected_sha512_sri = Some(ABC_SRI.to_owned());
        request
    }
    pub fn intact(&self) -> bool {
        fs::read(self.root.join("sentinel")).ok().as_deref() == Some(b"keep")
            && fs::read(self.stage.join("sentinel")).ok().as_deref() == Some(b"keep")
    }
    pub fn success(&self, result: &HttpTransferResult) -> bool {
        result.source_ref == self.url
            && result.bytes_written == 3
            && result.sha256 == HASH
            && fs::read(&result.staged_path).ok().as_deref() == Some(b"abc")
            && result.staged_path.is_file()
            && result
                .staged_path
                .parent()
                .and_then(|p| fs::canonicalize(p).ok())
                == fs::canonicalize(&self.stage).ok()
            && self.intact()
    }
    pub fn no_owned(&self) -> bool {
        fs::read_dir(&self.stage).unwrap().count() == 1
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.finish();
    }
}
pub(crate) fn epoch() -> SystemTime {
    SystemTime::UNIX_EPOCH
}

static BASELINE_MS: OnceLock<u64> = OnceLock::new();

pub(crate) fn baseline_ms() -> u64 {
    *BASELINE_MS.get_or_init(|| {
        let start = Instant::now();
        let fixture = Fixture::new(200, 0, false, false);
        let ok = HttpAdapter
            .transfer(&fixture.request(3, 15_000))
            .as_ref()
            .is_ok_and(|r| fixture.success(r));
        if ok {
            start.elapsed().as_millis().clamp(1, 15_000) as u64
        } else {
            50
        }
    })
}

pub(crate) fn control_delay_ms() -> u64 {
    (baseline_ms() * 2).clamp(25, 80)
}

pub(crate) fn generous_budget_ms(delay_ms: u64) -> u64 {
    delay_ms.saturating_add((baseline_ms() * 20).max(5_000))
}

pub(crate) fn stall_control_budget_ms() -> u64 {
    (baseline_ms() * 20).max(2_000)
}

pub(crate) fn stall_delay_ms() -> u64 {
    (baseline_ms() * 16).clamp(2_000, 8_000)
}

#[test]
fn pmg43_header_read_budget() {
    use std::io::ErrorKind;
    struct TimeoutOnce(Option<ErrorKind>);
    impl Read for TimeoutOnce {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            match self.0.take() {
                Some(kind) => Err(kind.into()),
                None => Ok(0),
            }
        }
    }
    for kind in [ErrorKind::TimedOut, ErrorKind::WouldBlock] {
        let prefix = b"GET /artifact HTTP/1.1\r\nHost: localhost\r\n";
        let suffix = b"User-Agent: wefton/0.1.0\r\n\r\n";
        let mut input = prefix
            .as_slice()
            .chain(TimeoutOnce(Some(kind)))
            .chain(suffix.as_slice());
        let mut starts = 0;
        let got =
            read_request_with_start(&mut input, &AtomicBool::new(false), |_| starts += 1).unwrap();
        assert_eq!(starts, 1);
        assert!(got.ends_with(suffix));
    }
}
