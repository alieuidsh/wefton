use super::support::{self, Fixture};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_contracts::turn_contract::{CancellationRequest, CancellationState};
use wefton_execution_ports::http::{HttpPort, HttpTransferRequest};
use wefton_foundation::core_error::ErrorCode;

#[derive(Default)]
struct Witness {
    flag: AtomicBool,
    observed: AtomicBool,
    samples: Mutex<Vec<u64>>,
    file: Mutex<Option<File>>,
    polls: AtomicUsize,
}

impl CancellationState for Witness {
    fn is_cancelled(&self) -> bool {
        self.polls.fetch_add(1, Ordering::SeqCst);
        if self.flag.load(Ordering::SeqCst) {
            if let Some(file) = self.file.lock().unwrap().as_ref() {
                self.samples
                    .lock()
                    .unwrap()
                    .push(file.metadata().unwrap().len());
            }
            self.observed.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}

fn run(mode: u8) -> bool {
    let fixture = Fixture::new(200, 0, false, false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let sink_port = fixture.sink_port;
    let url = format!("http://127.0.0.1:{port}/artifact");
    let stop = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(AtomicBool::new(false));
    let prefix_sent = Arc::new(AtomicBool::new(false));
    let state = Arc::new(Witness::default());
    let mut request = HttpTransferRequest {
        source_ref: url.clone(),
        staging_destination: fixture.stage.clone(),
        max_bytes: 3,
        expected_sha512_sri: None,
        declared_redirect_host: None,
        deadline: support::deadline(2000),
    };
    if mode == 2 {
        request.max_bytes = 2;
    }
    let (ready_tx, ready_rx) = mpsc::sync_channel(0);
    let worker = {
        let stop = Arc::clone(&stop);
        let gate = Arc::clone(&gate);
        let sent = Arc::clone(&prefix_sent);
        let state = Arc::clone(&state);
        thread::spawn(move || {
            ready_tx.send(()).unwrap();
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        if support::read_request(&mut stream).is_ok() {
                            let headers = format!(
                                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\nLocation: http://127.0.0.1:{sink_port}/redirect-target\r\n\r\n1\r\na\r\n"
                            );
                            let _ = stream.write_all(headers.as_bytes());
                            let _ = stream.flush();
                            sent.store(true, Ordering::SeqCst);
                            while !gate.load(Ordering::SeqCst)
                                && !stop.load(Ordering::SeqCst)
                                && !state.flag.load(Ordering::SeqCst)
                            {
                                thread::sleep(Duration::from_millis(1));
                            }
                            if !state.flag.load(Ordering::SeqCst) {
                                let suffix: &[u8] = if mode == 3 {
                                    b"2\r\nbc\r\n0\r\nX-Extra: 1\r\n\r\n"
                                } else {
                                    b"2\r\nbc\r\n0\r\n\r\n"
                                };
                                let _ = stream.write_all(suffix);
                                let _ = stream.flush();
                            }
                        }
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        })
    };
    ready_rx.recv().unwrap();
    let valid = thread::scope(|scope| {
        let task = scope.spawn(|| {
            HttpAdapter.transfer_from_hosts(
                &request,
                &[format!("127.0.0.1:{port}")],
                Some(state.as_ref()),
            )
        });
        let until = Instant::now().checked_add(Duration::from_secs(2)).unwrap();
        let mut path = None;
        while Instant::now() < until {
            if prefix_sent.load(Ordering::SeqCst)
                && let Ok(entries) = fs::read_dir(&fixture.stage)
            {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.file_name().is_some_and(|n| n != "sentinel")
                        && fs::read(&p).ok().as_deref() == Some(b"a")
                    {
                        path = Some(p);
                        break;
                    }
                }
            }
            if path.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let proved = path.is_some()
            && !state.flag.load(Ordering::SeqCst)
            && !state.observed.load(Ordering::SeqCst);
        if let Some(path) = path {
            *state.file.lock().unwrap() = File::open(path).ok();
        }
        if mode == 1 {
            state.flag.store(true, Ordering::SeqCst);
        }
        gate.store(true, Ordering::SeqCst);
        let result = task.join().unwrap();
        proved
            && fixture.intact()
            && match mode {
                0 | 3 => result.as_ref().is_ok_and(|r| {
                    r.source_ref == url
                        && r.bytes_written == 3
                        && r.sha256 == support::HASH
                        && fs::read(&r.staged_path).ok().as_deref() == Some(b"abc")
                }),
                1 => {
                    let samples = state.samples.lock().unwrap();
                    let mut file = state.file.lock().unwrap();
                    let witness = file.as_mut().is_some_and(|f| {
                        let mut bytes = Vec::new();
                        f.seek(SeekFrom::Start(0)).is_ok()
                            && f.read_to_end(&mut bytes).is_ok()
                            && bytes == b"a"
                            && f.metadata().unwrap().len() == 1
                    });
                    result
                        == Err(support::error(
                            ErrorCode::IoError,
                            "http transfer cancelled",
                            "http_cancelled",
                        ))
                        && state.observed.load(Ordering::SeqCst)
                        && !samples.is_empty()
                        && samples.iter().all(|n| *n == 1)
                        && witness
                        && fixture.no_owned()
                }
                _ => {
                    result
                        == Err(support::error(
                            ErrorCode::LimitExceeded,
                            "http maximum bytes exceeded",
                            "http_max_bytes_exceeded",
                        ))
                        && fixture.no_owned()
                }
            }
    });
    stop.store(true, Ordering::SeqCst);
    gate.store(true, Ordering::SeqCst);
    worker.join().unwrap();
    state.file.lock().unwrap().take();
    valid
}

pub(crate) fn n01_hosts_chunk_control() -> bool {
    run(0)
}

pub(crate) fn n01_hosts_cancel_between_chunks() -> bool {
    run(1)
}

pub(crate) fn n01_hosts_chunk_over_bound() -> bool {
    run(2)
}
pub(crate) fn n01_cancellation_none() -> bool {
    let fixture = Fixture::new(200, 0, false, false);
    let hosts = vec![format!("127.0.0.1:{}", fixture.port)];
    HttpAdapter
        .transfer_from_hosts(&fixture.request(3, 2000), &hosts, None)
        .as_ref()
        .is_ok_and(|result| fixture.success(result))
}

pub(crate) fn n01_body_extra_trailer() -> bool {
    run(3)
}

#[test]
fn crartifacts_09_quiet_cancel() {
    for body in [false, true] {
        let fixture = Fixture::new(200, 0, false, false);
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let host = socket.local_addr().unwrap().to_string();
        let mut req = fixture.request(3, 120_000);
        req.source_ref = format!("http://{host}/test");
        let state = Witness::default();
        let (tx, rx) = mpsc::channel();
        thread::scope(|s| {
            s.spawn(|| {
                let result = HttpAdapter.transfer_from_hosts(
                    &req,
                    std::slice::from_ref(&host),
                    Some(&state),
                );
                tx.send(result).unwrap();
            });
            let until = Instant::now() + Duration::from_secs(60);
            let mut stream = loop {
                if let Ok((stream, _)) = socket.accept() {
                    break stream;
                }
                assert!(Instant::now() < until, "client failed to connect");
                thread::yield_now();
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(60)))
                .unwrap();
            support::read_request(&mut stream).unwrap();
            if body {
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\na")
                    .unwrap();
                while !fs::read_dir(&fixture.stage)
                    .unwrap()
                    .flatten()
                    .any(|e| fs::read(e.path()).ok().as_deref() == Some(b"a"))
                {
                    assert!(Instant::now() < until);
                    thread::yield_now();
                }
            }
            state.flag.store(true, Ordering::SeqCst);
            let result = rx.recv_timeout(Duration::from_secs(60));
            drop(stream);
            assert_eq!(
                result.unwrap().unwrap_err(),
                support::error(
                    ErrorCode::IoError,
                    "http transfer cancelled",
                    "http_cancelled"
                )
            );
            assert!(fixture.no_owned());
        });
    }
}
