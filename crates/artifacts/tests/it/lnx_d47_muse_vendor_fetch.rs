use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::http::{HttpPort, HttpTransferRequest};

const ARTIFACT: &[u8] = b"muse-fixture-artifact-bytes";

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sri512(bytes: &[u8]) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha512};
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}

struct Stub {
    root: PathBuf,
    authority: String,
    stop: Arc<AtomicBool>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl Stub {
    fn start() -> Self {
        let root = std::env::temp_dir().join(format!("wefton-d47-{}", std::process::id()));
        let stage = root.join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let authority = format!("127.0.0.1:{port}");
        let manifest = format!(
            r#"{{"version":"9.9.9-test","checksum_algorithm":"sha256","artifacts":{{"x86_linux":{{"url":"http://{authority}/artifact","checksum":"{checksum}"}}}}}}"#,
            checksum = sha256_hex(ARTIFACT),
        );
        let channel = format!(
            r#"{{"channel":"muse-stable","version":"9.9.9-test","manifest_url":"http://{authority}/manifest.json"}}"#
        );
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let workers = vec![std::thread::spawn(move || {
            while !worker_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket.set_nonblocking(false).unwrap();
                        let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        let _ = socket.set_write_timeout(Some(std::time::Duration::from_secs(2)));
                        let mut buf = [0; 4096];
                        let Ok(n) = socket.read(&mut buf) else {
                            continue;
                        };
                        let line = String::from_utf8_lossy(&buf[..n]);
                        let path = line.split_whitespace().nth(1).unwrap_or("?");
                        let (status, body) = match path {
                            "/channel" => ("HTTP/1.1 200 OK", channel.clone().into_bytes()),
                            "/manifest.json" => ("HTTP/1.1 200 OK", manifest.clone().into_bytes()),
                            "/artifact" => ("HTTP/1.1 200 OK", ARTIFACT.to_vec()),
                            "/artifact-redirect" => {
                                ("HTTP/1.1 302 Found\r\nLocation: /artifact", Vec::new())
                            }
                            _ => ("HTTP/1.1 404 Not Found", Vec::new()),
                        };
                        let head = format!(
                            "{status}\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = socket.write_all(head.as_bytes());
                        let _ = socket.write_all(&body);
                        let _ = socket.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        })];
        Self {
            root,
            authority,
            stop,
            workers,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.authority)
    }

    fn request(&self, url: &str, sri: Option<String>, max_bytes: u64) -> HttpTransferRequest {
        HttpTransferRequest {
            source_ref: url.to_string(),
            staging_destination: self.root.join("stage"),
            max_bytes,
            expected_sha512_sri: sri,
            declared_redirect_host: None,
            deadline: PlatformDeadline {
                operation_id: "d47".into(),
                phase: "download".into(),
                remaining_ms: 30_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
        }
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        while let Some(worker) = self.workers.pop() {
            let _ = worker.join();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn reason(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.clone(),
        _ => panic!("reason missing: {error:?}"),
    }
}

fn bilingual(error: &wefton_foundation::core_error::WeftonError) -> (String, String) {
    let zh = match error.details.get("message_zh_tw") {
        Some(wefton_foundation::core_error::JsonValue::String(zh)) => zh.clone(),
        _ => panic!("zh-TW missing: {error:?}"),
    };
    assert!(!zh.is_ascii(), "zh-TW is Traditional Chinese: {zh}");
    (error.message.clone(), zh)
}

#[test]
fn lnx_d47_manifest_chain_verifies_and_refusals_hold() {
    let stub = Stub::start();
    let hosts = vec![stub.authority.clone()];

    let channel_bytes = std::fs::read(
        HttpAdapter
            .transfer_from_hosts(
                &stub.request(&stub.url("/channel"), None, 65536),
                &hosts,
                None,
            )
            .expect("channel")
            .staged_path,
    )
    .unwrap();
    let channel: serde_json::Value = serde_json::from_slice(&channel_bytes).unwrap();
    let manifest_url = channel["manifest_url"].as_str().unwrap().to_string();
    assert_eq!(manifest_url, stub.url("/manifest.json"));
    let manifest_bytes = std::fs::read(
        HttpAdapter
            .transfer_from_hosts(&stub.request(&manifest_url, None, 65536), &hosts, None)
            .expect("manifest")
            .staged_path,
    )
    .unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes).unwrap();
    let artifact = &manifest["artifacts"]["x86_linux"];
    let artifact_url = artifact["url"].as_str().unwrap().to_string();
    let checksum = artifact["checksum"].as_str().unwrap();
    let fetched = HttpAdapter
        .transfer_from_hosts(&stub.request(&artifact_url, None, 65536), &hosts, None)
        .expect("artifact");
    assert_eq!(fetched.sha256, checksum);
    assert_eq!(std::fs::read(&fetched.staged_path).unwrap(), ARTIFACT);

    let mut bad_sri = sri512(ARTIFACT);
    bad_sri.replace_range(8..9, "A");
    let error = HttpAdapter
        .transfer_from_hosts(
            &stub.request(&artifact_url, Some(bad_sri), 65536),
            &hosts,
            None,
        )
        .unwrap_err();
    assert_eq!(reason(&error), "http_digest_mismatch");
    let (en, _) = bilingual(&error);
    assert!(en.contains("pinned digest"), "{en}");

    let error = HttpAdapter
        .transfer_from_hosts(
            &stub.request(&artifact_url, None, 65536),
            &["example.invalid".to_string()],
            None,
        )
        .unwrap_err();
    assert_eq!(reason(&error), "http_host_not_admitted");
    assert!(error.message.contains("not admitted"), "{}", error.message);

    let error = HttpAdapter
        .transfer_from_hosts(
            &stub.request(&stub.url("/artifact-redirect"), None, 65536),
            &hosts,
            None,
        )
        .unwrap_err();
    assert_eq!(reason(&error), "http_redirect_refused");
}
