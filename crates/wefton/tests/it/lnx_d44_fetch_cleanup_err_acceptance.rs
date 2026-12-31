//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use base64::Engine as _;
use sha2::{Digest, Sha512};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_artifacts::native_release::acquire::fetch::{
    FetchError, FetchRequest, fetch_from_table,
};

const ID: &str = "fixture.cli";
const BINARY: &[u8] = b"#!/bin/sh\necho fixture\n";
const LONG: Duration = Duration::from_secs(20);

fn tarball(content: &[u8]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    header.set_size(content.len() as u64);
    header.set_mode(0o755);
    header.set_entry_type(tar::EntryType::Regular);
    builder
        .append_data(&mut header, "package/bin/fixcli", content)
        .unwrap();
    let raw = builder.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).unwrap();
    gz.finish().unwrap()
}

fn sri(bytes: &[u8]) -> String {
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}

struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl Server {
    fn start(good: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let workers = vec![thread::spawn(move || {
            while !worker_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        let good = good.clone();
                        thread::spawn(move || {
                            socket.set_nonblocking(false).unwrap();
                            let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = [0u8; 4096];
                            let _ = socket.read(&mut buf);
                            let _ = socket.write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    good.len()
                                )
                                .as_bytes(),
                            );
                            let _ = socket.write_all(&good);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        })];
        Self {
            port,
            stop,
            workers,
        }
    }

    fn table(&self, tgz: &[u8]) -> String {
        serde_json::json!([{
            "runtime_id": ID,
            "channel": "stable",
            "version": "1.2.3",
            "source_kind": "npm_tarball",
            "artifacts": [{
                "os": "linux",
                "arch": "x86_64",
                "url": format!("http://127.0.0.1:{}/good.tgz", self.port),
                "sri": sri(tgz),
                "triple": "x86_64-unknown-linux-musl",
                "windows": false,
                "max_bytes": 1_000_000,
                "entry": "bin/fixcli",
            }],
        }])
        .to_string()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn request(data: &std::path::Path) -> FetchRequest<'_> {
    FetchRequest {
        runtime_id: ID,
        os: "linux",
        arch: "x86_64",
        data_dir: data,
        deadline: LONG,
        exclusion: None,
    }
}

fn detail(error: &wefton_foundation::core_error::WeftonError, key: &str) -> String {
    match error.details.get(key) {
        Some(wefton_foundation::core_error::JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    }
}

struct CleanupFaultHttp {
    inner: HttpAdapter,
}

impl wefton_execution_ports::http::HttpPort for CleanupFaultHttp {
    fn transfer_from_hosts(
        &self,
        request: &wefton_execution_ports::http::HttpTransferRequest,
        hosts: &[String],
        cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let result = self
            .inner
            .transfer_from_hosts(request, hosts, cancellation)?;
        if let Some(staging) = request.staging_destination.parent()
            && let Ok(metadata) = std::fs::metadata(staging)
        {
            let mut permissions = metadata.permissions();
            permissions.set_readonly(true);
            let _ = std::fs::set_permissions(staging, permissions);
        }
        Ok(result)
    }
    fn transfer(
        &self,
        request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.transfer(request)
    }
}

#[test]
fn cleanup_failure_after_install_returns_cleanup_failed_with_installed_detail() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table(&tgz);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_path_buf();
    let http = CleanupFaultHttp { inner: HttpAdapter };
    let error: FetchError = fetch_from_table(&table, &request(&dir), &http)
        .expect_err("cleanup failure must be reported");
    assert_eq!(error.reason.code(), "fetch_cleanup_failed");
    assert!(error.reason.message_en().is_ascii() && !error.reason.message_en().is_empty());
    let zh = error.reason.message_zh_tw();
    assert!(
        zh.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "{zh}"
    );
    assert!(
        !zh.chars().any(|c| c.is_ascii_alphabetic()),
        "English leaked into zh-TW: {zh}"
    );
    let cause = error.extract_detail.as_deref().unwrap_or("");
    assert!(
        cause.contains("installed"),
        "must say installed so the caller does not refetch blindly: {cause}"
    );
    assert!(
        cause.contains("fetch-staging"),
        "must name the path: {cause}"
    );
    assert!(cause.contains('/'), "must be bilingual EN / zh: {cause}");
    let install = dir
        .join("runtimes")
        .join("fetched")
        .join(ID)
        .join("1.2.3-linux-x86_64");
    assert!(
        install.is_dir(),
        "install must exist despite cleanup failure"
    );
    fn find_executable(base: &std::path::Path) -> Option<PathBuf> {
        for entry in std::fs::read_dir(base).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = find_executable(&path) {
                    return Some(found);
                }
            } else if path.ends_with("bin/fixcli") {
                return Some(path);
            }
        }
        None
    }
    let executable = find_executable(&install).expect("executable must be placed");
    assert_eq!(std::fs::read(&executable).unwrap(), BINARY);
    let staging = dir.join("runtimes").join("fetch-staging");
    assert!(staging.is_dir(), "staging must remain after failed cleanup");
    assert!(
        std::fs::read_dir(&staging).unwrap().count() >= 1,
        "attempt leftover must remain"
    );
    let converted = error.clone().into_wefton_error();
    assert_eq!(detail(&converted, "reason"), "fetch_cleanup_failed");
    assert_eq!(detail(&converted, "message_zh_tw"), zh);
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    drop(temp);
}

#[test]
fn stale_attempt_from_dead_pid_is_swept_by_next_fetch() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table(&tgz);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_path_buf();
    let staging = dir.join("runtimes").join("fetch-staging");
    std::fs::create_dir_all(&staging).unwrap();
    let dead = staging.join("999999999-0");
    std::fs::create_dir_all(&dead).unwrap();
    std::fs::write(dead.join("staged-archive"), b"leftover").unwrap();
    let live = staging.join(format!("{}-99999", std::process::id()));
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(live.join("downloading"), b"live").unwrap();
    let other = staging.join("not-an-attempt");
    std::fs::create_dir_all(&other).unwrap();
    let outcome = fetch_from_table(&table, &request(&dir), &HttpAdapter).unwrap();
    assert!(!outcome.already_present);
    assert!(!dead.exists(), "dead-pid leftover must be swept");
    assert!(live.is_dir(), "live fetch must be kept");
    assert!(other.is_dir(), "non-attempt entries must be kept");
    assert_eq!(std::fs::read(&outcome.executable).unwrap(), BINARY);
    drop(temp);
}
