//! ACCEPTANCE:
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::http::{HttpPort, HttpTransferRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

const BODY: &[u8] = b"wefton-first-use-download-fixture";
const BODY_SHA256: &str = "8e4a4917cbff0490ec8afbc486afbff4b9bede9c47f9f0eafd05cb0490a8f548";
const BODY_SRI: &str = "sha512-9HEvr2nJfSFANGz4p/nMrSRRlyanpkzb7mfMJnQOv0RrKcb/mTasNFI5QrB4ibfM1PMxekpg0WCx7cZUH4aQWg==";
const WRONG_SRI: &str = "sha512-0kD2ACjeWLEnhpAHOGyMAZJ4htw8nVGeTdBOj3dN1osbguMt5bvh9tEfezCGLztLSDf88n4Z7d8rslk3l8o8uQ==";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Full,
    Range416,
    Partial,
    TruncateThenResume,
    TruncateThenIgnoreRange,
}

struct Rig {
    _root: wefton_testkit::TempDir,
    stage: PathBuf,
    url: String,
    requests: Arc<AtomicUsize>,
    ranges: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Rig {
    fn new(mode: Mode) -> Self {
        let root = wefton_testkit::TempDir::new("wefton-srpf03");
        let stage = root.join("stage");
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("sentinel"), b"keep").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(AtomicUsize::new(0));
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let requests = Arc::clone(&requests);
            let ranges = Arc::clone(&ranges);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut socket, _)) => {
                            socket.set_nonblocking(false).unwrap();
                            let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = socket.set_write_timeout(Some(Duration::from_secs(5)));
                            serve(&mut socket, mode, &requests, &ranges);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            _root: root,
            stage,
            url: format!("http://127.0.0.1:{port}/artifact"),
            requests,
            ranges,
            stop,
            worker: Some(worker),
        }
    }

    fn request(&self, sri: &str) -> HttpTransferRequest {
        let _ = Instant::now();
        HttpTransferRequest {
            source_ref: self.url.clone(),
            staging_destination: self.stage.clone(),
            max_bytes: 4096,
            expected_sha512_sri: Some(sri.to_owned()),
            declared_redirect_host: None,
            deadline: PlatformDeadline {
                operation_id: "sr-pf-03".into(),
                phase: "download".into(),
                remaining_ms: 15_000,
                absolute_not_after_utc: Some(SystemTime::now() + Duration::from_secs(30)),
                clock_evidence: ClockEvidence::Verified,
            },
        }
    }

    fn stage_names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.stage)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve(
    socket: &mut std::net::TcpStream,
    mode: Mode,
    requests: &AtomicUsize,
    ranges: &Mutex<Vec<String>>,
) {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 8192 {
        match socket.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => head.extend_from_slice(&buf[..n]),
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&head);
    let range = text.lines().find_map(|l| {
        l.to_ascii_lowercase()
            .strip_prefix("range:")
            .map(|v| v.trim().to_owned())
    });
    if let Some(range) = &range {
        ranges.lock().unwrap().push(range.clone());
    }
    let ordinal = requests.fetch_add(1, Ordering::SeqCst) + 1;
    match mode {
        Mode::Range416 if range.is_some() => respond(socket, 416, None, b""),
        Mode::Partial => {
            let _=socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-2/6\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc");
        }

        Mode::TruncateThenResume | Mode::TruncateThenIgnoreRange if ordinal == 1 => {
            let headers = format!(
                "HTTP/1.1 200 Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                BODY.len()
            );
            let _ = socket.write_all(headers.as_bytes());
            let _ = socket.write_all(&BODY[..10]);
            let _ = socket.flush();
            let _ = socket.shutdown(std::net::Shutdown::Write);
        }
        Mode::TruncateThenResume => {
            if range.as_deref() == Some("bytes=10-") {
                let rest = &BODY[10..];
                let headers = format!(
                    "HTTP/1.1 206 Status\r\nContent-Length: {}\r\nContent-Range: bytes 10-{}/{}\r\nConnection: close\r\n\r\n",
                    rest.len(),
                    BODY.len() - 1,
                    BODY.len()
                );
                let _ = socket.write_all(headers.as_bytes());
                let _ = socket.write_all(rest);
                let _ = socket.flush();
            } else {
                respond(socket, 200, None, BODY);
            }
        }
        _ => respond(socket, 200, None, BODY),
    }
}

fn respond(socket: &mut std::net::TcpStream, status: u16, _unused: Option<()>, body: &[u8]) {
    let headers = format!(
        "HTTP/1.1 {status} Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = socket.write_all(headers.as_bytes());
    let _ = socket.write_all(body);
    let _ = socket.flush();
}

#[test]
fn wrong_pinned_digest_is_refused_nothing_left_and_retry_succeeds() {
    let rig = Rig::new(Mode::Full);
    let err = HttpAdapter.transfer(&rig.request(WRONG_SRI)).unwrap_err();
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("http_digest_mismatch".to_owned()))
    );
    assert_eq!(
        err.details.get("message_zh_tw"),
        Some(&JsonValue::String(
            "下載的資料與鎖定的摘要不符。".to_owned()
        ))
    );
    assert_eq!(rig.stage_names(), vec!["sentinel".to_owned()]);
    assert_eq!(rig.requests.load(Ordering::SeqCst), 1);

    let result = HttpAdapter
        .transfer(&rig.request(BODY_SRI))
        .expect("right bytes succeed");
    assert_eq!(result.bytes_written, BODY.len() as u64);
    assert_eq!(result.sha256, BODY_SHA256);
    assert_eq!(fs::read(&result.staged_path).unwrap(), BODY);
    assert_eq!(rig.requests.load(Ordering::SeqCst), 2);
}

#[test]
fn interrupted_download_resumes_and_never_yields_a_partial_file() {
    let rig = Rig::new(Mode::TruncateThenResume);
    let err = HttpAdapter.transfer(&rig.request(BODY_SRI)).unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("http_transport_failed".to_owned()))
    );
    let names = rig.stage_names();
    assert!(
        names
            .iter()
            .all(|n| n == "sentinel" || n.ends_with(".part")),
        "{names:?}"
    );
    let part = names
        .iter()
        .find(|n| n.ends_with(".part"))
        .expect("resume state kept");
    assert_eq!(fs::read(rig.stage.join(part)).unwrap(), BODY[..10]);

    let result = HttpAdapter
        .transfer(&rig.request(BODY_SRI))
        .expect("resume succeeds");
    assert_eq!(fs::read(&result.staged_path).unwrap(), BODY);
    assert_eq!(result.sha256, BODY_SHA256);
    assert_eq!(
        rig.ranges.lock().unwrap().clone(),
        vec!["bytes=10-".to_owned()]
    );
    let names = rig.stage_names();
    assert!(
        names
            .iter()
            .all(|n| !n.ends_with(".part") && !n.ends_with(".lockdir")),
        "{names:?}"
    );
}

#[test]
fn interrupted_download_restarts_cleanly_when_server_ignores_range() {
    let rig = Rig::new(Mode::TruncateThenIgnoreRange);
    assert!(HttpAdapter.transfer(&rig.request(BODY_SRI)).is_err());
    let result = HttpAdapter
        .transfer(&rig.request(BODY_SRI))
        .unwrap_or_else(|e| {
            panic!(
                "restart succeeds: {e:?} ranges={:?} stage={:?}",
                rig.ranges.lock().unwrap(),
                rig.stage_names()
            )
        });
    assert_eq!(fs::read(&result.staged_path).unwrap(), BODY);
    assert_eq!(result.bytes_written, BODY.len() as u64);
    assert_eq!(
        rig.ranges.lock().unwrap().clone(),
        vec!["bytes=10-".to_owned()]
    );
}

fn part_name(rig: &Rig, suffix: &str) -> PathBuf {
    use sha2::Digest;
    let key: String = sha2::Sha256::digest(BODY_SRI.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    rig.stage.join(format!(".wefton-http-{key}.{suffix}"))
}
#[test]
fn crartifacts_11_abandoned_lock() {
    let rig = Rig::new(Mode::Full);
    for pid in [None, Some(""), Some("oops")] {
        let path = part_name(&rig, "lockdir");
        fs::create_dir(&path).unwrap();
        if let Some(text) = pid {
            fs::write(path.join("pid"), text).unwrap();
        }
        let out = HttpAdapter.transfer(&rig.request(BODY_SRI)).unwrap();
        assert_eq!(out.sha256, BODY_SHA256);
        fs::remove_file(out.staged_path).unwrap();
        assert_eq!(rig.stage_names(), vec!["sentinel"]);
    }
}
#[test]
fn crartifacts_13_range_416() {
    let rig = Rig::new(Mode::Range416);
    fs::write(part_name(&rig, "part"), [0; 100]).unwrap();
    let out = HttpAdapter.transfer(&rig.request(BODY_SRI)).unwrap();
    assert_eq!(out.sha256, BODY_SHA256);
    assert_eq!(out.bytes_written, BODY.len() as u64);
    assert_eq!(fs::read(out.staged_path).unwrap(), BODY);
    assert_eq!(rig.requests.load(Ordering::SeqCst), 2);
    assert_eq!(*rig.ranges.lock().unwrap(), vec!["bytes=100-"]);
    assert_eq!(rig.stage_names().len(), 2);
}
#[test]
fn crartifacts_14_unsolicited_range() {
    let rig = Rig::new(Mode::Partial);
    let mut request = rig.request(BODY_SRI);
    request.expected_sha512_sri = None;
    assert!(HttpAdapter.transfer(&request).is_err());
    assert_eq!(rig.stage_names(), vec!["sentinel"]);
}
