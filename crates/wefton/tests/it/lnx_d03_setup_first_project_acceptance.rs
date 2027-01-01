//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const MUSE: &str = "meta.muse";
const MUSE_VERSION: &str = "1.4.28-R10562.1";
const MUSE_SRI: &str = "sha512-vzxOPeBqvEunmqG4pn0qrITetpxlpHdizlaRFL3KusqW7570rl7Dab8K4E7gIM9gRxvp7f2XY6viKzvMjkne5w==";
const MUSE_SHIM: &[u8] = b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\necho \"muse 1.4.28-R10562.1\"\nelse\necho \"muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id\"\nfi\n";

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn plant_muse_on_path(bin: &Path) {
    let path = bin.join("muse");
    std::fs::write(&path, MUSE_SHIM).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn plant_muse_login(home: &Path) {
    let dir = home.join(".config/muse");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("auth.json"), b"{\"fixture\":true}").unwrap();
    // Only wefton's own sign-in counts.
    let own = home.join(".local/share/wefton/sign-ins/meta.muse/muse");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("auth.json"), b"{\"fixture\":true}").unwrap();
    std::fs::write(own.join(".auth.json.lock"), b"").unwrap();
}

fn plant_muse_login_in_data(data: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let logins = data.join("logins");
    let dir = logins.join("meta.muse/muse");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(
        logins.join("meta.muse"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let auth = dir.join("auth.json");
    std::fs::write(&auth, b"{\"fixture\":true}").unwrap();
    std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
    let lock = dir.join(".auth.json.lock");
    std::fs::write(&lock, b"").unwrap();
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn plant_fetched_muse(data: &Path) -> (PathBuf, String) {
    let dir = data
        .join("runtimes")
        .join("fetched")
        .join(MUSE)
        .join(format!(
            "{MUSE_VERSION}-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("muse");
    std::fs::write(&path, MUSE_SHIM).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let hash = sha256_hex(MUSE_SHIM);
    let receipt = serde_json::json!({
        "runtime_id": MUSE,
        "version": MUSE_VERSION,
        "sri": MUSE_SRI,
        "executable": "muse",
        "executable_sha256": hash,
    });
    std::fs::write(dir.join("fetch-receipt.json"), receipt.to_string()).unwrap();
    (path, hash)
}

fn signed_muse_list() -> Vec<u8> {
    use base64::Engine as _;
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence = 10;
    // Replace the shipped block, just as the fixture floor does. A
    // duplicate would reject the list before setup could try the CLI.
    for block in wefton_contracts::runtime_list::document::parse_document(include_bytes!(
        "fixtures/lnx_d47_muse_floor.json"
    ))
    .unwrap()
    .clis
    {
        crate::harness::time_fmt::put_block(&mut document, block);
    }
    let payload = wefton_contracts::runtime_list::document::render_document(&document);
    let seed = [
        0x4c, 0xcd, 0x08, 0x9b, 0x28, 0xff, 0x96, 0xda, 0x9d, 0xb6, 0xc3, 0x46, 0xec, 0x11, 0x4e,
        0x0f, 0x5b, 0x8a, 0x31, 0x9f, 0x35, 0xab, 0xa6, 0x24, 0xda, 0x8c, 0xf6, 0xed, 0x4f, 0xb8,
        0xa6, 0xfb,
    ];
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    let signature = signer.sign(&payload);
    serde_json::to_vec(&serde_json::json!({
        "key_id": "lnx-d47-muse-fixture",
        "payload": base64::engine::general_purpose::STANDARD.encode(payload),
        "signature": base64::engine::general_purpose::STANDARD.encode(signature.as_ref()),
    }))
    .unwrap()
}

fn write_answers(root: &Path, name: &str, body: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::write(&path, body).unwrap();
    path
}

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("file.txt"), "content").unwrap();
    git(&repo, &["add", "file.txt"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qm",
            "init",
        ],
    );
    repo
}

fn run_setup_real(
    root: &Path,
    bin: &Path,
    home: &Path,
    repo: &Path,
    answers: &Path,
    data: &Path,
    source: (&Path, Option<u16>),
) -> Output {
    let (list, list_server) = source;
    let host_path = std::env::var_os("PATH").unwrap_or_default();
    let has_bwrap = std::env::split_paths(&host_path).any(|dir| dir.join("bwrap").is_file());
    assert!(
        has_bwrap,
        "real_iso: this test needs real bubblewrap on the vm host PATH"
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let mut path = bin.display().to_string();
    path.push(':');
    path.push_str(&host_path.to_string_lossy());
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", path)
        .env("HOME", home)
        .env("USER", "test")
        .env("WEFTON_LANG", "en")
        .env("WEFTON_CANARY_CONNECT", &connect)
        .env("WEFTON_TEST_RUNTIME_LIST", "lnx-d47-muse")
        .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
        .env("WEFTON_SETUP_TIMING", "1")
        .env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", list.display()),
        )
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", root)
        .current_dir(repo)
        // No `--defaults`: the front refuses it combined with `--answers-file`.
        .args([
            "setup",
            "--machine",
            "--answers-file",
            answers.to_str().unwrap(),
            "--confirm",
            "--actor",
            "human:test",
            "--data-dir",
        ])
        .arg(data);
    if let Some(port) = list_server {
        command.env("WEFTON_TEST_SIGNED_FETCH_PORT", port.to_string());
        command.env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("http://127.0.0.1:{port}/list"),
        );
    }
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(300))
        .expect("bounded installed setup command");
    drop(listener);
    for line in String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter(|line| line.starts_with("setup-phase "))
    {
        eprintln!("{line}");
    }
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("test-network-refused:"),
        "setup attempted a non-loopback network connection"
    );
    output
}

fn last_json(output: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix('{').map(|_| line))
        .and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| {
            panic!(
                "no JSON report; stdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
}

#[test]
fn real_iso_setup_first_project_acceptance_opens_project_in_fresh_data_dir() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path().canonicalize().unwrap();
    let repo = fixture_repo(&root);
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    plant_muse_on_path(&bin);
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    plant_muse_login(&home);
    let data = root.join("data");
    plant_fetched_muse(&data);
    plant_muse_login_in_data(&data);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!data.join("context.json").exists());
    let answers = write_answers(
        &root,
        "answers.json",
        r#"{"useDefaults":true,"runtime":"meta.muse","environmentReady":true,"loginRuntimes":["meta.muse"]}"#,
    );
    let list = root.join("muse-list.json");
    std::fs::write(&list, signed_muse_list()).unwrap();
    let output = run_setup_real(&root, &bin, &home, &repo, &answers, &data, (&list, None));
    assert_eq!(
        output.status.code(),
        Some(0),
        "signed-in setup opens the first project: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report = last_json(&output);
    assert_eq!(report["ok"], true, "{report}");
    assert!(
        report["platform_faults"]
            .as_array()
            .is_some_and(|faults| faults.is_empty()),
        "no platform faults: {report}"
    );
    assert_eq!(report["steps"][5]["ok"], true, "{report}");
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    let mut rows = db
        .prepare("SELECT id FROM records WHERE collection = 'projects'")
        .unwrap();
    let ids: Vec<String> = rows
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|id| id.unwrap())
        .collect();
    assert_eq!(ids.len(), 1, "one persisted project: {ids:?}: {report}");
    assert_eq!(
        report["steps"][5]["detail"],
        format!(
            "opened repo. no project checks configured: only a reviewer looks at the work, unless a task says what to run. Looked for package.json, pnpm-lock.yaml, yarn.lock, bun.lock, test.sh, Cargo.toml, Cargo.lock, go.mod, mvnw, pom.xml, gradlew, build.gradle, Makefile, justfile, CTestTestfile.cmake, CMakeLists.txt, .NET, composer.json, Gemfile, RSpec, Deno, tox.ini, pytest, unittest, tests/. Describe your checks in checks.json (see docs/checks.md), then run wefton project checks set --project {} --file checks.json --actor human:test --data-dir {}",
            ids[0],
            wefton_foundation::next_command::quote(&data.to_string_lossy())
        ),
        "{report}"
    );
    let worktree = data.join("worktrees").join(&ids[0]).join("worker");
    assert!(worktree.is_dir(), "worker copy at {worktree:?}: {report}");
    let evidence = data.join("evidence").join(&ids[0]);
    assert!(evidence.is_dir(), "evidence dir at {evidence:?}: {report}");
}

#[cfg(all(debug_assertions, feature = "test-runtime"))]
#[test]
fn real_iso_setup_uses_cached_list_when_server_is_silent() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Instant;

    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path().canonicalize().unwrap();
    let repo = fixture_repo(&root);
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    plant_muse_on_path(&bin);
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    plant_muse_login(&home);
    let answers = write_answers(
        &root,
        "answers.json",
        r#"{"useDefaults":true,"runtime":"meta.muse","environmentReady":true,"loginRuntimes":["meta.muse"]}"#,
    );
    let prepare = |name: &str| {
        let data = root.join(name);
        plant_fetched_muse(&data);
        plant_muse_login_in_data(&data);
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(data.join("runtimes/runtime-list.json"), signed_muse_list()).unwrap();
        std::fs::write(data.join("runtimes/runtime-list.seq"), "10").unwrap();
        data
    };
    let baseline_data = prepare("baseline");
    let silent_data = prepare("silent");
    let absent = root.join("absent-list.json");
    let start = Instant::now();
    let baseline = run_setup_real(
        &root,
        &bin,
        &home,
        &repo,
        &answers,
        &baseline_data,
        (&absent, None),
    );
    let baseline_time = start.elapsed();
    assert!(
        baseline.status.success(),
        "{}",
        String::from_utf8_lossy(&baseline.stderr)
    );

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let accepted = Arc::new(AtomicUsize::new(0));
    let (server_stop, server_accepted) = (stop.clone(), accepted.clone());
    let server = std::thread::spawn(move || {
        let mut connections = Vec::new();
        while !server_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    server_accepted.fetch_add(1, Ordering::Relaxed);
                    connections.push(stream);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => panic!("silent server: {e}"),
            }
        }
    });
    let start = Instant::now();
    let output = run_setup_real(
        &root,
        &bin,
        &home,
        &repo,
        &answers,
        &silent_data,
        (&absent, Some(port)),
    );
    let elapsed = start.elapsed();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        accepted.load(Ordering::Relaxed),
        1,
        "setup must request the list once"
    );
    assert!(output.status.success(), "{stdout} {stderr}");
    assert!(
        elapsed <= baseline_time + Duration::from_secs(5),
        "silent={elapsed:?} baseline={baseline_time:?}"
    );
    assert!(
        stdout
            .lines()
            .chain(stderr.lines())
            .any(|line| line.contains("runtime list cached")
                && line.contains("sequence 10")
                && line.contains("wefton setup")),
        "{stdout} {stderr}"
    );
    assert!(
        last_json(&output)["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|step| step["elapsed_ms"].as_u64().is_some())
    );

    // Exercise both a normal slow response and the command named by the
    // preceding offline notice, using a fresh process for each setup.
    let slow_data = prepare("slow");
    for (data, delay) in [(&slow_data, 2500), (&silent_data, 4500)] {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "setup never contacted the list server"
                        );
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("list server: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            std::thread::sleep(Duration::from_millis(delay));
            let body = signed_muse_list();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        });
        let start = Instant::now();
        let output = run_setup_real(
            &root,
            &bin,
            &home,
            &repo,
            &answers,
            data,
            (&absent, Some(port)),
        );
        let elapsed = start.elapsed();
        server.join().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout} {stderr}");
        assert!(elapsed >= Duration::from_millis(delay), "{elapsed:?}");
        assert!(
            !stdout.contains("runtime list source is unavailable")
                && !stderr.contains("runtime list source is unavailable"),
            "{stdout} {stderr}"
        );
    }
}
