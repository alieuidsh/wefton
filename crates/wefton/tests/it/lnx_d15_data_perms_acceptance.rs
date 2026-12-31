//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::harness::ext::run_command_timeout;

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

fn plant_fetched_muse(data: &Path) {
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
    let receipt = serde_json::json!({
        "runtime_id": MUSE,
        "version": MUSE_VERSION,
        "sri": MUSE_SRI,
        "executable": "muse",
        "executable_sha256": sha256_hex(MUSE_SHIM),
    });
    std::fs::write(dir.join("fetch-receipt.json"), receipt.to_string()).unwrap();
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
    let output = wefton_testkit::git::command()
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

fn tighten_tree(root: &Path) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        if metadata.file_type().is_symlink() {
            continue;
        }
        let mode = metadata.permissions().mode();
        if mode & 0o077 != 0 {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & !0o077))
                .unwrap();
        }
        if metadata.is_dir() {
            for entry in std::fs::read_dir(&path).unwrap() {
                stack.push(entry.unwrap().path());
            }
        }
    }
}

fn walk(base: &Path, dir: &Path, seen: &mut Vec<String>, bad: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.strip_prefix(base).unwrap().display().to_string();
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        if metadata.file_type().is_symlink() {
            continue;
        }
        let mode = metadata.permissions().mode() & 0o7777;
        seen.push(format!("{mode:o} {name}"));
        if mode & 0o077 != 0 {
            bad.push(format!("{mode:o} {name}"));
        }
        if metadata.is_dir() {
            walk(base, &path, seen, bad);
        }
    }
}

#[test]
fn real_iso_d15_setup_creates_owner_only_tree_under_umask_zero() {
    let host_path = std::env::var_os("PATH").unwrap_or_default();
    let has_bwrap = std::env::split_paths(&host_path).any(|dir| dir.join("bwrap").is_file());
    assert!(
        has_bwrap,
        "real_iso: this test needs real bubblewrap on the vm host PATH"
    );
    let parent = wefton_testkit::ForceTempDir::new().unwrap();
    let parent = parent.path().canonicalize().unwrap();
    let repo = parent.join("first-project");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "d15@example.invalid"]);
    git(&repo, &["config", "user.name", "d15"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("README.md"), b"d15\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    assert!(repo.join(".git").is_dir());
    let bin = parent.join("bin");
    std::fs::create_dir(&bin).unwrap();
    plant_muse_on_path(&bin);
    let home = parent.join("home");
    std::fs::create_dir(&home).unwrap();
    plant_muse_login(&home);
    let data = parent.join("fresh-data");
    std::fs::create_dir(&data).unwrap();
    plant_fetched_muse(&data);
    plant_muse_login_in_data(&data);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    tighten_tree(&data.join("runtimes"));
    let answers = write_answers(
        &parent,
        "answers.json",
        r#"{"useDefaults":true,"runtime":"meta.muse","environmentReady":true,"loginRuntimes":["meta.muse"]}"#,
    );
    let list = parent.join("muse-list.json");
    std::fs::write(&list, signed_muse_list()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let mut path = bin.display().to_string();
    path.push(':');
    path.push_str(&host_path.to_string_lossy());
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg("umask 000; exec \"$@\"")
        .arg("d15")
        .arg(env!("CARGO_BIN_EXE_wefton"))
        // No `--defaults`: the front refuses it combined with `--answers-file`.
        .args(["setup", "--machine", "--answers-file"])
        .arg(&answers)
        .args(["--confirm", "--actor", "human:test", "--data-dir"])
        .arg(&data)
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", path)
        .env("HOME", home)
        .env("USER", "test")
        .env("WEFTON_CANARY_CONNECT", &connect)
        .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
        .env("WEFTON_TEST_RUNTIME_LIST", "lnx-d47-muse")
        .env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", list.display()),
        )
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", &parent)
        .current_dir(&repo);
    let output = run_command_timeout(&mut command, Duration::from_secs(120))
        .expect("bounded installed setup command");
    drop(listener);
    let mut seen = Vec::new();
    let mut bad = Vec::new();
    assert!(data.is_dir(), "setup must create the data dir");
    assert_eq!(
        std::fs::metadata(&data).unwrap().permissions().mode() & 0o7777,
        0o700,
        "the data dir itself must be created 0700"
    );
    walk(&data, &data, &mut seen, &mut bad);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        seen.iter().any(|entry| entry.ends_with(" wefton.db")),
        "setup must create the database; saw {seen:?}
stderr: {stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("\"step\":\"project\"") && !stdout.contains("not_git_repo"),
        "setup must run the project step from the git repo; stdout: {stdout}"
    );
    let mode = std::fs::metadata(data.join("evidence"))
        .unwrap_or_else(|_| {
            panic!(
                "setup from a git repo must create {}; stdout: {stdout}\nstderr: {stderr}",
                data.join("evidence").display()
            )
        })
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(
        mode, 0o700,
        "setup from a git repo must create the evidence dir owner-only"
    );
    let projects: Vec<_> = std::fs::read_dir(data.join("evidence"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(
        projects.len(),
        1,
        "setup must open exactly one first project"
    );
    let mode = std::fs::metadata(&projects[0])
        .unwrap()
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(
        mode,
        0o700,
        "setup from a git repo must create the project evidence dir owner-only: {}",
        projects[0].display()
    );
    assert!(
        bad.is_empty(),
        "group/other-accessible entries: {bad:?}\nall: {seen:?}"
    );
}
