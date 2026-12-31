//! ACCEPTANCE: A signed list from a later time, as a person's.
//! installed wefton meets it: `status` and `doctor` count what was left out,
//! and the runner tells the leader the runtime notes once.
#![cfg(all(target_os = "linux", feature = "test-runtime", debug_assertions))]

use crate::real_iso_runtime_list_ship_01_acceptance::fixture_envelope;
use crate::runner_autostart::{PROJECT, seed_project, stop_by_decision, temp_root};
use std::time::{Duration, Instant};
use wefton_contracts::runtime_list::client::{ClientBlock, ClientNote};
use wefton_state_ports::store::StorePort;

#[test]
fn a_later_list_reaches_the_leader_status_and_doctor() {
    let root = temp_root();
    let dir = root.path();
    seed_project(dir);
    stop_by_decision(dir);
    let mut list = crate::harness::time_fmt::list_for_signing();
    list.sequence = 5;
    let mut later = list.clis[0].clone();
    later.runtime_id = "example.later".into();
    later.versions[0].admission = "staged".into();
    list.clis.push(later);
    list.client = Some(ClientBlock {
        latest: Some("900.1.2".into()),
        min: Some("900.0.0".into()),
        notes: vec![ClientNote {
            runtime_id: "example.later".into(),
            since: Some("2027-01-05".into()),
            en: "a flag was renamed".into(),
            zh: "參數已改名".into(),
        }],
    });
    let embedded = dir.join("embedded.json");
    std::fs::write(&embedded, fixture_envelope(&list, false)).unwrap();
    let typed = |words: &[&str]| {
        let mut command = crate::harness::ext::wefton_command();
        command
            .args(words)
            .arg("--data-dir")
            .arg(dir)
            .env("WEFTON_RUNNER_AUTO_START", "1")
            .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
            .env("WEFTON_TEST_RUNTIME_LIST_EMBEDDED", &embedded);
        let output =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(75))
                .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };

    let status: serde_json::Value = serde_json::from_str(&typed(&["status", "--json"])).unwrap();
    let doctor: serde_json::Value =
        serde_json::from_str(&typed(&["doctor", "--no-canary", "--json"])).unwrap();
    for report in [&status, &doctor] {
        let said = report["runtime_list"]["client"].as_array().unwrap();
        let kinds: Vec<_> = said.iter().map(|said| said["kind"].as_str()).collect();
        let all = ["wefton_release", "runtime_list_newer", "runtime_note"].map(Some);
        assert_eq!(kinds, all, "{report}");
    }
    let human = typed(&["status", "--human"]);
    for words in [
        "versions below 900.0.0 are no longer supported",
        "too old for 1 entries of the runtime list: example.later 0.163.0",
        "example.later (since 2027-01-05): a flag was renamed",
    ] {
        assert!(human.contains(words), "{words}: {human}");
    }

    typed(&["runner", "start", "--project", PROJECT, "--daemon"]);
    let store = crate::harness::review_loop::bind(&dir.join("projects").join(PROJECT));
    let begin = Instant::now();
    let inbox = loop {
        let row = store.get("leader-inbox", PROJECT).unwrap();
        let text = row.map_or_else(String::new, |row| format!("{:?}", row.fields));
        if text.contains("runtime_note") {
            break text;
        }
        assert!(
            begin.elapsed() < Duration::from_secs(90),
            "not told: {text}"
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    stop_by_decision(dir);
    assert_eq!(
        inbox
            .matches("versions below 900.0.0 are no longer supported")
            .count(),
        1,
        "{inbox}"
    );
    assert_eq!(inbox.matches("a flag was renamed").count(), 1, "{inbox}");
    assert!(!inbox.contains("too old for"), "{inbox}");
}

#[test]
fn release_check_reaches_runner_and_tells_once_after_restart() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::thread;

    let root = temp_root();
    let dir = root.path();
    let scratch = dir.join("release-scratch");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&scratch)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let stopped = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let private_stage = Arc::new(AtomicBool::new(false));
    let worker_stop = stopped.clone();
    let worker_calls = calls.clone();
    let worker_private = private_stage.clone();
    let worker_scratch = scratch.clone();
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(120);
        while !worker_stop.load(Ordering::Relaxed) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut line = String::new();
                    let _ = BufReader::new((&mut stream).take(4096)).read_line(&mut line);
                    let body = if line
                        .contains("/alieuidsh/wefton/releases/latest/download/SHA256SUMS")
                    {
                        worker_calls.fetch_add(1, Ordering::Relaxed);
                        let private = std::fs::read_dir(&worker_scratch)
                            .unwrap()
                            .take(16)
                            .filter_map(Result::ok)
                            .any(|entry| {
                                entry
                                    .file_name()
                                    .to_string_lossy()
                                    .starts_with("wefton-release-check-")
                                    && entry.metadata().is_ok_and(|metadata| {
                                        metadata.is_dir()
                                            && metadata.permissions().mode() & 0o777 == 0o700
                                    })
                            });
                        worker_private.store(private, Ordering::Relaxed);
                        "0000000000000000000000000000000000000000000000000000000000000000  wefton-900.1.2-x86_64-unknown-linux-gnu.tar.gz\n0000000000000000000000000000000000000000000000000000000000000000  install.sh\n"
                    } else {
                        ""
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("local release server: {error}"),
            }
        }
    });
    seed_project(dir);
    stop_by_decision(dir);
    let typed = |words: &[&str]| {
        let mut command = wefton_testkit::wefton_command_from("/bin/sh");
        command
            .args(["-c", "umask 0002; exec \"$@\"", "newversion-test"])
            .arg(env!("CARGO_BIN_EXE_wefton"))
            .args(words)
            .arg("--data-dir")
            .arg(dir)
            .env("WEFTON_RUNNER_AUTO_START", "1")
            .env("TMPDIR", &scratch)
            .env("WEFTON_TEST_SIGNED_FETCH_PORT", port.to_string())
            .env(
                "WEFTON_RUNTIME_LIST_URL",
                format!("http://127.0.0.1:{port}/list"),
            );
        let output =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(75))
                .unwrap();
        assert!(
            output.status.success() || words.first() == Some(&"doctor"),
            "{words:?}: {:?} {} {}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    typed(&[
        "settings",
        "set",
        "runtimes.wefton_release_check",
        "false",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]);
    let project_store = crate::harness::review_loop::bind(&dir.join("projects").join(PROJECT));
    project_store
        .delete("runner-maintenance", "runtime-models", None)
        .unwrap();
    typed(&["runner", "start", "--project", PROJECT, "--daemon"]);
    let deadline = Instant::now() + Duration::from_secs(25);
    while !project_store
        .get("runner-maintenance", "runtime-models")
        .unwrap()
        .is_some_and(|row| row.fields.contains_key("last_ok"))
    {
        assert!(
            Instant::now() < deadline,
            "runner did not complete a maintenance round"
        );
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "the disabled check contacted the server"
    );
    stop_by_decision(dir);
    typed(&[
        "settings",
        "set",
        "runtimes.wefton_release_check",
        "true",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]);
    typed(&["runner", "start", "--project", PROJECT, "--daemon"]);
    let store = crate::harness::review_loop::bind(&dir.join("projects").join(PROJECT));
    let deadline = Instant::now() + Duration::from_secs(25);
    let inbox = loop {
        let text = store
            .get("leader-inbox", PROJECT)
            .unwrap()
            .map_or_else(String::new, |row| format!("{:?}", row.fields));
        if text.contains("wefton-release:900.1.2") {
            break text;
        }
        assert!(
            Instant::now() < deadline,
            "not told: {text}; calls={}; check={:?}; schedule={:?}",
            calls.load(Ordering::Relaxed),
            crate::harness::review_loop::bind(dir)
                .get("runner-runtime-schedule", "wefton-release-observation")
                .unwrap(),
            crate::harness::review_loop::bind(dir)
                .get("runner-runtime-schedule", "wefton-release-check")
                .unwrap()
        );
        thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(inbox.matches("wefton-release:900.1.2").count(), 1);
    let status = typed(&["status", "--human"]);
    assert_eq!(
        status
            .lines()
            .filter(|line| line.contains("github.com/alieuidsh/wefton#install"))
            .count(),
        1,
        "{status}"
    );
    assert!(
        typed(&["doctor", "--no-canary", "--json"]).contains("github.com/alieuidsh/wefton#install")
    );
    let doctor: serde_json::Value =
        serde_json::from_str(&typed(&["doctor", "--no-canary"])).unwrap();
    assert!(
        doctor["runtime_list"]["client"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("wefton ")
                    && message.contains("github.com/alieuidsh/wefton#install")))
    );
    stop_by_decision(dir);
    typed(&[
        "settings",
        "set",
        "runtimes.wefton_release_check",
        "false",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]);
    let disabled_status: serde_json::Value =
        serde_json::from_str(&typed(&["status", "--json"])).unwrap();
    assert!(
        !disabled_status["runtime_list"]["client"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["kind"] == "wefton_release")),
        "{disabled_status}"
    );
    typed(&[
        "settings",
        "set",
        "runtimes.wefton_release_check",
        "true",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]);
    typed(&["runner", "start", "--project", PROJECT, "--daemon"]);
    thread::sleep(Duration::from_secs(2));
    stop_by_decision(dir);
    let inbox = format!(
        "{:?}",
        store.get("leader-inbox", PROJECT).unwrap().unwrap().fields
    );
    assert_eq!(inbox.matches("wefton-release:900.1.2").count(), 1);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    crate::harness::review_loop::bind(dir)
        .update(
            "runner-runtime-schedule",
            "wefton-release-observation",
            None,
            &mut |row| {
                row.fields.insert(
                    "failed".into(),
                    wefton_foundation::core_error::JsonValue::Bool(true),
                );
                row.fields.insert(
                    "checked_at".into(),
                    wefton_foundation::core_error::JsonValue::Number(
                        wefton_foundation::core_error::JsonNumber::Unsigned(100),
                    ),
                );
                Ok(None)
            },
        )
        .unwrap();
    let doctor: serde_json::Value =
        serde_json::from_str(&typed(&["doctor", "--no-canary"])).unwrap();
    assert_eq!(
        doctor["runtime_list"]["releaseCheck"]["message"],
        "Release not checked since 1970-01-01 (UTC).",
        "{doctor}"
    );
    assert!(
        private_stage.load(Ordering::Relaxed),
        "release staging directory was not private under umask 0002"
    );
    stopped.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert_eq!(
        std::fs::read_dir(&scratch).unwrap().count(),
        0,
        "release scratch was not cleaned"
    );
}
