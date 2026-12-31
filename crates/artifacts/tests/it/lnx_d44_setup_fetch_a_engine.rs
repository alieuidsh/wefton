//! The fetch engine through its production
//! function, against a loopback fixture server. Nothing here touches the internet.

use base64::Engine as _;
use sha2::{Digest, Sha512};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_artifacts::native_release::acquire::fetch::{
    FetchError, FetchReason, FetchRequest, fetch_from_table, fetch_runtime, target_address,
};

const ID: &str = "fixture.cli";
const BINARY: &[u8] = b"#!/bin/sh\necho fixture\n";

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
    sink_port: u16,
    #[cfg(target_os = "linux")]
    requests: Arc<AtomicUsize>,
    sink_hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl Server {
    fn start(good: Vec<u8>) -> Self {
        Self::start_inner(good, None)
    }

    /// The sink answers with the good bytes, for the declared-redirect test.
    fn start_redirect(good: Vec<u8>) -> Self {
        let body = good.clone();
        Self::start_inner(good, Some(body))
    }

    fn start_inner(good: Vec<u8>, sink_body: Option<Vec<u8>>) -> Self {
        let source = TcpListener::bind("127.0.0.1:0").unwrap();
        let sink = TcpListener::bind("127.0.0.1:0").unwrap();
        let (port, sink_port) = (
            source.local_addr().unwrap().port(),
            sink.local_addr().unwrap().port(),
        );
        source.set_nonblocking(true).unwrap();
        sink.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicUsize::new(0));
        let sink_hits = Arc::new(AtomicUsize::new(0));
        let mut tampered = good.clone();
        let last = tampered.len() / 2;
        tampered[last] ^= 0x01;
        let big = vec![0u8; 1_048_576];
        let mut workers = Vec::new();
        {
            let (stop, requests) = (Arc::clone(&stop), Arc::clone(&requests));
            workers.push(thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match source.accept() {
                        Ok((mut socket, _)) => {
                            let (good, tampered, big) = (good.clone(), tampered.clone(), big.clone());
                            let (stop, requests) = (Arc::clone(&stop), Arc::clone(&requests));
                            thread::spawn(move || {
                                socket.set_nonblocking(false).unwrap();
                                let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                                let mut buf = [0u8; 4096];
                                let n = socket.read(&mut buf).unwrap_or(0);
                                requests.fetch_add(1, Ordering::SeqCst);
                                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                                let path = head.split(' ').nth(1).unwrap_or("").to_owned();
                                let send = |socket: &mut std::net::TcpStream, body: &[u8]| {
                                    let _ = socket.write_all(
                                        format!(
                                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            body.len()
                                        )
                                        .as_bytes(),
                                    );
                                    let _ = socket.write_all(body);
                                };
                                match path.as_str() {
                                    "/good.tgz" => send(&mut socket, &good),
                                    "/tampered.tgz" => send(&mut socket, &tampered),
                                    "/big.tgz" => send(&mut socket, &big),
                                    "/redirect.tgz" => {
                                        let _ = socket.write_all(
                                            format!("HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\nLocation: http://127.0.0.1:{sink_port}/elsewhere\r\n\r\n").as_bytes(),
                                        );
                                    }
                                    "/slow.tgz" => {
                                        let _ = socket.write_all(
                                            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", good.len()).as_bytes(),
                                        );
                                        let _ = socket.write_all(&good[..4]);
                                        while !stop.load(Ordering::SeqCst) {
                                            thread::sleep(Duration::from_millis(10));
                                        }
                                    }
                                    _ => {
                                        let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                                    }
                                }
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            }));
        }
        {
            let (stop, hits) = (Arc::clone(&stop), Arc::clone(&sink_hits));
            workers.push(thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match sink.accept() {
                        Ok((mut socket, _)) => {
                            hits.fetch_add(1, Ordering::SeqCst);
                            if let Some(body) = &sink_body {
                                socket.set_nonblocking(false).unwrap();
                                let _ =
                                    socket.set_read_timeout(Some(Duration::from_secs(2)));
                                let mut buf = [0u8; 4096];
                                let _ = socket.read(&mut buf);
                                let _ = socket.write_all(
                                    format!(
                                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        body.len()
                                    )
                                    .as_bytes(),
                                );
                                let _ = socket.write_all(body);
                            }
                        }
                        Err(_) => thread::sleep(Duration::from_millis(2)),
                    }
                }
            }));
        }
        Self {
            port,
            sink_port,
            #[cfg(target_os = "linux")]
            requests,
            sink_hits,
            stop,
            workers,
        }
    }

    fn table_value(&self, route: &str, tgz: &[u8], max_bytes: u64) -> serde_json::Value {
        serde_json::json!([{
            "runtime_id": ID,
            "channel": "stable",
            "version": "1.2.3",
            "source_kind": "npm_tarball",
            "artifacts": [{
                "os": "linux",
                "arch": "x86_64",
                "url": format!("http://127.0.0.1:{}{route}", self.port),
                "sri": sri(tgz),
                "triple": "x86_64-unknown-linux-musl",
                "windows": false,
                "max_bytes": max_bytes,
                "entry": "bin/fixcli",
            }],
        }])
    }

    fn table(&self, route: &str, tgz: &[u8], max_bytes: u64) -> String {
        self.table_value(route, tgz, max_bytes).to_string()
    }

    fn table_redirected(&self, route: &str, tgz: &[u8], max_bytes: u64) -> String {
        let mut value = self.table_value(route, tgz, max_bytes);
        value[0]["redirect_host"] = serde_json::Value::String("127.0.0.1".into());
        value.to_string()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
        let _ = self.sink_port;
    }
}

struct Data(PathBuf);
impl Data {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wefton-fetch-a-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn listing(&self) -> Vec<String> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                out.push(
                    path.strip_prefix(base)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
                if path.is_dir() {
                    walk(base, &path, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.0, &self.0, &mut out);
        out.sort();
        out
    }
}
impl Drop for Data {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn request<'a>(data: &'a Data, deadline: Duration) -> FetchRequest<'a> {
    FetchRequest {
        runtime_id: ID,
        os: "linux",
        arch: "x86_64",
        data_dir: &data.0,
        deadline,
        exclusion: None,
    }
}

const LONG: Duration = Duration::from_secs(20);

fn refused(result: Result<impl std::fmt::Debug, FetchError>) -> FetchReason {
    result.expect_err("the fetch must be refused").reason
}

// This fixture fetches and installs a Linux shell executable.
#[cfg(target_os = "linux")]
#[test]
fn good_fixture_is_fetched_verified_and_placed_then_second_fetch_is_a_no_op() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let data = Data::new("good");
    let original = std::fs::metadata(&data.0).unwrap().permissions();
    let first = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter).unwrap();
    assert!(!first.already_present);
    assert_eq!(first.bytes, tgz.len() as u64);
    assert_eq!(first.version, "1.2.3");
    assert_eq!(std::fs::read(&first.executable).unwrap(), BINARY);
    assert!(
        first
            .executable
            .starts_with(data.0.join("runtimes").join("fetched"))
    );
    {
        use std::os::unix::fs::PermissionsExt;
        let mut path = first.executable.as_path();
        while path != data.0 {
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700,
                "{path:?}"
            );
            path = path.parent().unwrap();
        }
        let install = &first.install_dir;
        for path in [
            install.join("fetch-receipt.json"),
            install.with_file_name(".publish.lock"),
        ] {
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600,
                "{path:?}"
            );
        }
    }
    let listing = data.listing();
    assert!(
        !listing.iter().any(|p| p.contains("fetch-staging")),
        "staging left behind: {listing:?}"
    );
    let seen = server.requests.load(Ordering::SeqCst);
    let second = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter).unwrap();
    assert!(second.already_present);
    assert_eq!(second.bytes, 0);
    assert_eq!(second.executable, first.executable);
    assert_eq!(
        server.requests.load(Ordering::SeqCst),
        seen,
        "no-op must not download"
    );
    assert_eq!(std::fs::metadata(&data.0).unwrap().permissions(), original);
    std::fs::write(&first.executable, b"changed").unwrap();
    let third = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter).unwrap();
    assert!(!third.already_present);
    assert_eq!(std::fs::read(&third.executable).unwrap(), BINARY);
    assert!(!data.listing().iter().any(|p| p.contains("fetch-staging")));
}

#[test]
fn one_byte_changed_download_is_refused_and_nothing_is_left() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/tampered.tgz", &tgz, 1_000_000);
    let data = Data::new("tamper");
    let reason = refused(fetch_from_table(
        &table,
        &request(&data, LONG),
        &HttpAdapter,
    ));
    assert_eq!(reason, FetchReason::DigestMismatch);
    assert_eq!(data.listing(), Vec::<String>::new());
}

#[test]
fn over_cap_download_is_refused_mid_stream_and_nothing_is_left() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/big.tgz", &tgz, 65_536);
    let data = Data::new("big");
    let reason = refused(fetch_from_table(
        &table,
        &request(&data, LONG),
        &HttpAdapter,
    ));
    assert_eq!(reason, FetchReason::SizeExceeded);
    assert_eq!(data.listing(), Vec::<String>::new());
}

#[test]
fn redirect_to_a_foreign_host_is_refused_without_contacting_it() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/redirect.tgz", &tgz, 1_000_000);
    let data = Data::new("redirect");
    let reason = refused(fetch_from_table(
        &table,
        &request(&data, LONG),
        &HttpAdapter,
    ));
    assert_eq!(reason, FetchReason::HostRefused);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        server.sink_hits.load(Ordering::SeqCst),
        0,
        "redirect target was contacted"
    );
    assert_eq!(data.listing(), Vec::<String>::new());
}

#[test]
fn deadline_hit_stops_the_download_and_nothing_is_left() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/slow.tgz", &tgz, 1_000_000);
    let data = Data::new("slow");
    let started = Instant::now();
    let reason = refused(fetch_from_table(
        &table,
        &request(&data, Duration::from_millis(800)),
        &HttpAdapter,
    ));
    assert_eq!(reason, FetchReason::DeadlineExpired);
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "deadline not honoured"
    );
    assert_eq!(data.listing(), Vec::<String>::new());
}

#[test]
fn unreachable_source_is_offline_and_unknown_runtime_is_not_in_table() {
    let tgz = tarball(BINARY);
    let dead = {
        let server = Server::start(tgz.clone());
        let table = server.table("/good.tgz", &tgz, 1_000_000);
        drop(server);
        table
    };
    let data = Data::new("offline");
    let reason = refused(fetch_from_table(&dead, &request(&data, LONG), &HttpAdapter));
    assert_eq!(reason, FetchReason::Offline);
    assert_eq!(data.listing(), Vec::<String>::new());
    let other = FetchRequest {
        runtime_id: "no.such.runtime",
        ..request(&data, LONG)
    };
    // The product table is used here, and an id outside it never reaches the network.
    assert_eq!(
        refused(fetch_runtime(&other, &HttpAdapter)),
        FetchReason::NotInTable
    );
    assert_eq!(data.listing(), Vec::<String>::new());
}

#[test]
fn every_reason_has_a_code_and_english_and_traditional_chinese_text() {
    use FetchReason::*;
    let all = [
        (NotInTable, "fetch_not_in_table"),
        (HostRefused, "fetch_host_refused"),
        (SizeExceeded, "fetch_size_exceeded"),
        (DigestMismatch, "fetch_digest_mismatch"),
        (Offline, "fetch_offline"),
        (DeadlineExpired, "fetch_deadline_expired"),
        (ExtractFailed, "fetch_extract_failed"),
        (AdmissionRefused, "fetch_admission_refused"),
    ];
    for (reason, code) in all {
        assert_eq!(reason.code(), code);
        assert!(reason.message_en().is_ascii() && !reason.message_en().is_empty());
        let zh = reason.message_zh_tw();
        assert!(
            zh.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{code}: {zh}"
        );
        assert!(
            !zh.chars().any(|c| c.is_ascii_alphabetic()),
            "English leaked into zh-TW: {zh}"
        );
        let error = FetchError {
            reason,
            runtime_id: ID.into(),
            extract_detail: None,
        }
        .into_wefton_error();
        assert!(matches!(
            error.details.get("message_zh_tw"),
            Some(wefton_foundation::core_error::JsonValue::String(text)) if text == zh
        ));
    }
}

fn detail(error: &wefton_foundation::core_error::WeftonError, key: &str) -> String {
    match error.details.get(key) {
        Some(wefton_foundation::core_error::JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    }
}

#[test]
fn redirect_declared_loopback_hop_is_served_through_fetch() {
    let tgz = tarball(BINARY);
    let server = Server::start_redirect(tgz.clone());
    let table = server.table_redirected("/redirect.tgz", &tgz, 1_000_000);
    let data = Data::new("redir");
    let outcome = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter).unwrap();
    assert!(!outcome.already_present);
    assert_eq!(std::fs::read(&outcome.executable).unwrap(), BINARY);
    assert_eq!(
        server.sink_hits.load(Ordering::SeqCst),
        1,
        "the one declared hop reaches the sink"
    );
    assert!(
        !data.listing().iter().any(|p| p.contains("fetch-staging")),
        "staging left behind"
    );
}

#[test]
fn f1_unchecked_runtime_id_is_not_echoed() {
    for hostile in [
        "../../etc/passwd",
        "C:\\Windows\\System32\\x",
        "has space",
        "",
    ] {
        let error = FetchError {
            reason: FetchReason::NotInTable,
            runtime_id: hostile.into(),
            extract_detail: None,
        }
        .into_wefton_error();
        assert_eq!(detail(&error, "runtime_id"), "invalid", "echoed: {hostile}");
        assert_eq!(detail(&error, "reason"), "fetch_not_in_table");
    }
    // Charset-valid but secret-shaped: the redacting constructor masks it.
    let secret = format!("ghp_{}", "a".repeat(36));
    let error = FetchError {
        reason: FetchReason::NotInTable,
        runtime_id: secret.clone(),
        extract_detail: None,
    }
    .into_wefton_error();
    let echoed = detail(&error, "runtime_id");
    assert!(
        !echoed.contains(&secret),
        "secret echoed verbatim: {echoed}"
    );
    assert_ne!(echoed, secret);
}

#[test]
fn f2_missing_data_dir_is_born_private() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let data = Data::new("f2");
    let leaf = data.0.join("missing");
    let req = FetchRequest {
        data_dir: &leaf,
        ..request(&data, LONG)
    };
    let outcome = fetch_from_table(&table, &req, &HttpAdapter).unwrap();
    assert!(leaf.is_dir());
    assert!(outcome.executable.starts_with(&leaf));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&leaf).unwrap().permissions().mode() & 0o777,
            0o700,
            "data dir leaf must be private"
        );
    }
    // A refusal still removes a data dir this call created.
    let tampered = server.table("/tampered.tgz", &tgz, 1_000_000);
    let gone = data.0.join("missing-refused");
    let req = FetchRequest {
        data_dir: &gone,
        ..request(&data, LONG)
    };
    assert_eq!(
        refused(fetch_from_table(&tampered, &req, &HttpAdapter)),
        FetchReason::DigestMismatch
    );
    assert!(!gone.exists(), "created data dir left behind on refusal");
}

#[test]
#[cfg(unix)]
fn f3_broken_symlink_install_dir_is_replaced() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let data = Data::new("f3link");
    let install = data
        .0
        .join("runtimes")
        .join("fetched")
        .join(ID)
        .join("1.2.3-linux-x86_64");
    std::fs::create_dir_all(install.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("nowhere-at-all", &install).unwrap();
    assert!(!install.exists(), "test setup must dangle");
    let outcome = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter).unwrap();
    assert!(!outcome.already_present);
    assert!(install.is_dir(), "dangling link must be replaced");
    assert!(
        !std::fs::symlink_metadata(&install)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read(&outcome.executable).unwrap(), BINARY);
    assert!(
        !data.listing().iter().any(|p| p.contains("fetch-staging")),
        "staging left behind"
    );
}

#[test]
fn f3_failed_place_leaves_no_partial_parent() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let data = Data::new("f3perm");
    let id_dir = data.0.join("runtimes").join("fetched").join(ID);
    // The blocker is platform-shaped but the invariant is identical: placement
    // fails and the pre-existing tree plus an empty staging dir is all that is
    // left. Unix fails the rename into a read-only directory; Windows ignores
    // directory-readonly, so a file at the id path blocks creation instead.
    #[cfg(unix)]
    {
        std::fs::create_dir_all(&id_dir).unwrap();
        let mut perms = std::fs::metadata(&id_dir).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&id_dir, perms).unwrap();
    }
    #[cfg(windows)]
    {
        std::fs::create_dir_all(id_dir.parent().unwrap()).unwrap();
        std::fs::write(&id_dir, b"keep").unwrap();
    }
    assert_eq!(
        refused(fetch_from_table(
            &table,
            &request(&data, LONG),
            &HttpAdapter
        )),
        FetchReason::ExtractFailed
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&id_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // The pre-existing tree is untouched and staging is empty.
    assert_eq!(
        data.listing(),
        vec![
            "runtimes".to_owned(),
            "runtimes/fetched".to_owned(),
            format!("runtimes/fetched/{ID}"),
        ]
    );
}

#[test]
fn f3_file_parent_fails_cleanly() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let data = Data::new("f3file");
    let blocker = data.0.join("runtimes").join("fetched").join(ID);
    std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    std::fs::write(&blocker, b"keep").unwrap();
    assert_eq!(
        refused(fetch_from_table(
            &table,
            &request(&data, LONG),
            &HttpAdapter
        )),
        FetchReason::ExtractFailed
    );
    assert_eq!(std::fs::read(&blocker).unwrap(), b"keep");
    assert_eq!(
        data.listing(),
        vec![
            "runtimes".to_owned(),
            "runtimes/fetched".to_owned(),
            format!("runtimes/fetched/{ID}"),
        ]
    );
}

fn pi_archive(content: &[u8]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    header.set_size(content.len() as u64);
    header.set_mode(0o755);
    header.set_entry_type(tar::EntryType::Regular);
    builder.append_data(&mut header, "pi/pi", content).unwrap();
    let raw = builder.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).unwrap();
    gz.finish().unwrap()
}

impl Server {
    fn table_https_archive(&self, route: &str, tgz: &[u8], entry: &str) -> String {
        serde_json::json!([{
            "runtime_id": "pi.pi",
            "channel": "stable",
            "version": "1.10.0",
            "source_kind": "https_archive",
            "artifacts": [{
                "os": "linux",
                "arch": "x86_64",
                "url": format!("http://127.0.0.1:{}{route}", self.port),
                "sri": sri(tgz),
                "triple": "x86_64-unknown-linux-gnu",
                "windows": false,
                "max_bytes": 1_000_000,
                "entry": entry,
            }],
        }])
        .to_string()
    }
}

#[test]
fn pi_https_archive_lands_at_entry_path_with_no_vendor_dir() {
    let tgz = pi_archive(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table_https_archive("/good.tgz", &tgz, "pi/pi");
    let data = Data::new("pi-place");
    let req = FetchRequest {
        runtime_id: "pi.pi",
        os: "linux",
        arch: "x86_64",
        data_dir: &data.0,
        deadline: LONG,
        exclusion: None,
    };
    let first = fetch_from_table(&table, &req, &HttpAdapter).unwrap();
    let install = data
        .0
        .join("runtimes")
        .join("fetched")
        .join("pi.pi")
        .join("1.10.0-linux-x86_64");
    assert_eq!(first.executable, install.join("pi").join("pi"));
    assert_eq!(std::fs::read(&first.executable).unwrap(), BINARY);
    let listing = data.listing();
    assert!(
        !listing.iter().any(|p| p.contains("codex-extracted")),
        "vendor-specific extraction dir leaked into the install tree: {listing:?}"
    );
    assert!(
        !listing.iter().any(|p| p.contains("extracted")),
        "extraction staging dir leaked into the install tree: {listing:?}"
    );
    let second = fetch_from_table(&table, &req, &HttpAdapter).unwrap();
    assert!(second.already_present);
    assert_eq!(second.executable, first.executable);
}

#[cfg(unix)]
struct CleanupFaultHttp {
    inner: HttpAdapter,
}

#[cfg(unix)]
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
#[cfg(unix)]
fn cleanup_failure_after_install_returns_cleanup_failed_with_installed_detail() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let data = Data::new("cleanup-fault");
    let http = CleanupFaultHttp { inner: HttpAdapter };
    let error = fetch_from_table(&table, &request(&data, LONG), &http)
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
    let install = data
        .0
        .join("runtimes")
        .join("fetched")
        .join(ID)
        .join("1.2.3-linux-x86_64");
    assert!(
        install.is_dir(),
        "install must exist despite cleanup failure"
    );
    let listing = data.listing();
    let exe_rel = listing
        .iter()
        .find(|p| p.ends_with("bin/fixcli"))
        .expect("executable must be placed");
    assert_eq!(std::fs::read(data.0.join(exe_rel)).unwrap(), BINARY);
    let staging = data.0.join("runtimes").join("fetch-staging");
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
}

#[test]
fn stale_attempt_from_dead_pid_is_swept_by_next_fetch() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let data = Data::new("sweep-dead");
    let staging = data.0.join("runtimes").join("fetch-staging");
    std::fs::create_dir_all(&staging).unwrap();
    let dead = staging.join("999999999-0");
    std::fs::create_dir_all(&dead).unwrap();
    std::fs::write(dead.join("staged-archive"), b"leftover").unwrap();
    let live = staging.join(format!("{}-99999", std::process::id()));
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(live.join("downloading"), b"live").unwrap();
    let other = staging.join("not-an-attempt");
    std::fs::create_dir_all(&other).unwrap();
    let outcome = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter).unwrap();
    assert!(!outcome.already_present);
    assert!(!dead.exists(), "dead-pid leftover must be swept");
    assert!(live.is_dir(), "live fetch must be kept");
    assert!(other.is_dir(), "non-attempt entries must be kept");
    assert_eq!(std::fs::read(&outcome.executable).unwrap(), BINARY);
    std::fs::remove_dir_all(&live).unwrap();
    std::fs::remove_dir_all(&other).unwrap();
}

#[test]
fn stale_attempt_sweep_caps_staging_entries() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let data = Data::new("sweep-cap");
    let staging = data.0.join("runtimes").join("fetch-staging");
    std::fs::create_dir_all(&staging).unwrap();
    for index in 0..256 {
        std::fs::create_dir(staging.join(format!("keep-{index}"))).unwrap();
    }

    let outcome = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter).unwrap();
    assert!(!outcome.already_present);

    std::fs::create_dir(staging.join("keep-over-cap")).unwrap();
    let error = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter)
        .expect_err("oversized staging scans must fail closed");
    assert_eq!(error.reason, FetchReason::CleanupFailed);
    assert!(
        error
            .extract_detail
            .as_deref()
            .unwrap_or_default()
            .contains("staging entry limit exceeded")
    );
}

#[test]
fn fetch_outcome_carries_the_verified_source_for_admission() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let data = Data::new("provenance");
    let url = format!("http://127.0.0.1:{}/good.tgz", server.port);
    let first = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter).unwrap();
    assert_eq!(first.url, url);
    assert_eq!(first.sri, sri(&tgz));
    let second = fetch_from_table(&table, &request(&data, LONG), &HttpAdapter).unwrap();
    assert!(second.already_present);
    assert_eq!(second.url, url);
    assert_eq!(second.sri, sri(&tgz));
}

#[test]
fn target_address_names_the_table_url_for_error_messages() {
    let tgz = tarball(BINARY);
    let server = Server::start(tgz.clone());
    let table = server.table("/good.tgz", &tgz, 1_000_000);
    let url = format!("http://127.0.0.1:{}/good.tgz", server.port);
    assert_eq!(
        target_address(&table, ID, "linux", "x86_64"),
        Some(("1.2.3".to_owned(), url))
    );
    assert_eq!(target_address(&table, "nope", "linux", "x86_64"), None);
    assert_eq!(target_address("not json", ID, "linux", "x86_64"), None);
}

/// The production exclusion, for the real fetch pipeline: one exclusive
/// take per replaced install.
#[cfg(target_os = "linux")]
struct DirHold {
    _held: wefton_host_state::run_locks::RunLock,
}

#[cfg(target_os = "linux")]
impl wefton_artifacts::native_lease::ExclusiveHold for DirHold {}

#[cfg(target_os = "linux")]
struct DirExclusion(std::path::PathBuf);

#[cfg(target_os = "linux")]
impl wefton_artifacts::native_lease::InstallExclusion for DirExclusion {
    fn hold_exclusive(
        &self,
        runtime: &str,
        install: &str,
    ) -> Result<
        Box<dyn wefton_artifacts::native_lease::ExclusiveHold>,
        wefton_artifacts::native_lease::HoldError,
    > {
        wefton_host_state::run_locks::take_exclusive(
            &self.0,
            &wefton_host_state::run_locks::run_key(runtime, install),
        )
        .map(|held| {
            Box::new(DirHold { _held: held })
                as Box<dyn wefton_artifacts::native_lease::ExclusiveHold>
        })
        .map_err(|error| match error {
            wefton_host_state::run_locks::TakeError::Busy => {
                wefton_artifacts::native_lease::HoldError::Busy
            }
            wefton_host_state::run_locks::TakeError::Unsupported => {
                wefton_artifacts::native_lease::HoldError::Unsupported
            }
            wefton_host_state::run_locks::TakeError::Io(_) => {
                wefton_artifacts::native_lease::HoldError::Unavailable
            }
        })
    }
}

/// A turn runs the fetched install while `setup fetch` replaces it: the
/// fetch refuses with InstallBusy naming the install, and removes
/// nothing. The turn ends; the retry replaces. Goes red when the lock
/// call of the fetch entry is taken out.
#[test]
#[cfg(target_os = "linux")]
fn replace_during_a_turn_is_busy_names_the_install_and_keeps_all() {
    use sha2::Digest;
    let v1 = tarball(b"#!/bin/sh\necho one\n");
    let server1 = Server::start(v1.clone());
    let table1 = server1.table("/good.tgz", &v1, 1_000_000);
    let data = Data::new("fetch-busy");
    let req = || FetchRequest {
        exclusion: Some(std::sync::Arc::new(DirExclusion(data.0.clone()))
            as std::sync::Arc<dyn wefton_artifacts::native_lease::InstallExclusion>),
        ..request(&data, LONG)
    };
    let first = fetch_from_table(&table1, &req(), &HttpAdapter).unwrap();
    assert!(!first.already_present);
    let sha256 = {
        let bytes = std::fs::read(&first.executable).unwrap();
        sha2::Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let install = wefton_host_state::run_locks::install_for_digest(&sha256).unwrap();
    let key = wefton_host_state::run_locks::run_key(ID, &install);
    // The turn holds the install while the new version arrives.
    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let (drop_tx, drop_rx) = std::sync::mpsc::channel::<()>();
    let holder_data = data.0.clone();
    let holder_key = key.clone();
    let holder = std::thread::spawn(move || {
        let _turn = wefton_host_state::run_locks::take_shared(
            &holder_data,
            &holder_key,
            std::time::Duration::from_secs(0),
        )
        .unwrap();
        held_tx.send(()).unwrap();
        drop_rx.recv().unwrap();
    });
    held_rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .unwrap();
    // Same version, new bytes: the receipt's sri no longer matches, so
    // the fetch replaces the place instead of reporting it present.
    let v2 = tarball(b"#!/bin/sh\necho two\n");
    let server2 = Server::start(v2.clone());
    let table2 = serde_json::json!([{
        "runtime_id": ID,
        "channel": "stable",
        "version": "1.2.3",
        "source_kind": "npm_tarball",
        "artifacts": [{
            "os": "linux",
            "arch": "x86_64",
            "url": format!("http://127.0.0.1:{}/good.tgz", server2.port),
            "sri": sri(&v2),
            "triple": "x86_64-unknown-linux-musl",
            "windows": false,
            "max_bytes": 1_000_000u64,
            "entry": "bin/fixcli",
        }],
    }])
    .to_string();
    let error = fetch_from_table(&table2, &req(), &HttpAdapter)
        .expect_err("the replace refuses while the install runs");
    assert_eq!(error.reason, FetchReason::InstallBusy);
    assert_eq!(error.runtime_id, ID);
    assert_eq!(error.extract_detail.as_deref(), Some(install.as_str()));
    assert_eq!(
        std::fs::read(&first.executable).unwrap(),
        b"#!/bin/sh\necho one\n"
    );
    // The turn ends: the retry replaces, and the old install goes.
    drop_tx.send(()).unwrap();
    holder.join().unwrap();
    let second = fetch_from_table(&table2, &req(), &HttpAdapter).unwrap();
    assert!(!second.already_present);
    assert_eq!(second.executable, first.executable);
    assert_eq!(
        std::fs::read(&second.executable).unwrap(),
        b"#!/bin/sh\necho two\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn placement_is_private_under_permissive_umasks() {
    for mask in ["000", "0002"] {
        let output = std::process::Command::new("sh")
            .args(["-c", r#"umask "$1" || exit 1; shift; exec "$@""#, "sh", mask])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "lnx_d44_setup_fetch_a_engine::good_fixture_is_fetched_verified_and_placed_then_second_fetch_is_a_no_op"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "umask {mask}: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
