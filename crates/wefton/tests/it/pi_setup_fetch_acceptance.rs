//! ACCEPTANCE: the installed `setup fetch` command asks whether a runtime is offered
//! before it makes any request.
#![cfg(all(debug_assertions, target_os = "linux"))]

use std::fs;
use std::time::Duration;

/// An id without a list row, registry entry or trust policy is not offered, so its
/// download row must stay unused:
/// the command refuses before any request. The row used here points at a counting stub.
#[test]
fn pi_setup_fetch_makes_no_request_for_an_id_that_is_not_offered() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(stream);
        }
    });
    let tmp = wefton_testkit::TempDir::new("id-not-offered");
    let data = tmp.join("data");
    let home = tmp.join("home");
    fs::create_dir_all(&home).unwrap();
    let table = serde_json::json!([{
        "runtime_id": "example.unfetchable", "channel": "stable", "version": "9.9.9",
        "source_kind": "https_archive",
        "artifacts": [{
            "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
            "url": format!("http://127.0.0.1:{port}/pi.tar.gz"),
            "sri": format!("sha512-{}", "A".repeat(86) + "=="), "triple": "x86_64-unknown-linux-gnu", "windows": false,
            "max_bytes": 1024, "entry": "pi/pi",
        }],
    }]);
    fs::write(tmp.join("table.json"), table.to_string()).unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(&home)
        .args([
            "setup",
            "fetch",
            "--runtime",
            "example.unfetchable",
            "--json",
        ])
        .args(["--actor", "human:test", "--data-dir"])
        .arg(&data)
        .env("HOME", &home)
        .env_remove("WEFTON_RUNTIME_LIST_URL")
        .env("WEFTON_TEST_FETCH_TABLE", tmp.join("table.json"));
    let output = super::harness::ext::run_command_timeout(&mut command, Duration::from_secs(75))
        .expect("installed command must terminate");
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(!output.status.success(), "{said}");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a request went out: {said}"
    );
    assert!(said.contains("runtime_not_offered"), "{said}");
}
