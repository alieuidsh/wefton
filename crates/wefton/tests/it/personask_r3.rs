//! A call over MCP is never a person, on either
//! surface, whatever the actor flag says; `--machine` and
//! `--answers-file` never skip the person; the restore `--actor=`
//! form parses; a lost acceptance is completed by a refused rerun.
#![cfg(all(debug_assertions, target_os = "linux"))]

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One tools/call round trip against a `wefton mcp` server on the
/// given surface, unbound and outside every sandbox: exactly what an
/// MCP client can send.
fn mcp_call(
    surface: &str,
    server_dir: &std::path::Path,
    tool: &str,
    args: &[&str],
) -> serde_json::Value {
    std::fs::create_dir_all(server_dir).unwrap();
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .args(["mcp", "--data-dir"])
        .arg(server_dir)
        .args(["--mcp-surface", surface])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in ["WEFTON_AGENT", "WEFTON_AGENT_ID", "WEFTON_PRINCIPAL"] {
        command.env_remove(name);
    }
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            let _ = send.send(serde_json::from_str::<serde_json::Value>(&line).unwrap());
        }
    });
    let frame = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":tool,"arguments":{"args":args}}});
    writeln!(input, "{frame}").unwrap();
    let reply = receive
        .recv_timeout(Duration::from_secs(120))
        .expect("the MCP server answers the call");
    drop(input);
    let _ = child.kill();
    let _ = child.wait();
    reply
}

/// A legacy backup (no key fingerprint, carries its own key) plus the
/// key file that opens it.
fn legacy_backup(root: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let backup = root.join("backup");
    std::fs::create_dir(&backup).unwrap();
    let db = rusqlite::Connection::open(backup.join("state.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('legacy');")
        .unwrap();
    drop(db);
    let key = root.join("key");
    std::fs::write(&key, [3u8; 32]).unwrap();
    std::fs::write(backup.join("backup.key"), [3u8; 32]).unwrap();
    let entry = |name: &str| {
        let bytes = std::fs::read(backup.join(name)).unwrap();
        serde_json::json!({"name": name, "sha256": hex(&Sha256::digest(&bytes)), "bytes": bytes.len()})
    };
    let data_to_sign = serde_json::json!({"createdAt": "2026-11-18T00:00:00.000Z", "files": [entry("state.sqlite"), entry("backup.key")]});
    let mut mac = Hmac::<Sha256>::new_from_slice(&[3u8; 32]).unwrap();
    mac.update(&serde_json::to_vec(&data_to_sign).unwrap());
    let manifest = serde_json::json!({"createdAt": data_to_sign["createdAt"], "files": data_to_sign["files"], "hmac": hex(&mac.finalize().into_bytes())});
    std::fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    (backup, key)
}

fn restore_args<'a>(
    backup: &'a std::path::Path,
    data: &'a std::path::Path,
    key: &'a std::path::Path,
    extra: &[&'a str],
) -> Vec<&'a str> {
    let mut args = vec![
        "restore",
        backup.to_str().unwrap(),
        "--data-dir",
        data.to_str().unwrap(),
        "--key-file",
        key.to_str().unwrap(),
        "--accept-unverified",
    ];
    args.extend_from_slice(extra);
    args
}

/// the failure, both surfaces: an MCP call with a made-up `--actor human:x`
/// passes nothing: restore refuses and writes nothing. V1 refuses
/// these tools before dispatch (they are not offered to the role);
/// legacy dispatches and the one person gate refuses.
#[test]
fn real_iso_personask_r3_mcp_restore_fake_actor_refused() {
    for surface in ["v1", "legacy"] {
        let tmp = tempfile::tempdir().unwrap();
        let (backup, key) = legacy_backup(tmp.path());
        let data = tmp.path().join("data");
        let args = restore_args(&backup, &data, &key, &["--actor", "human:made-up"]);
        let reply = mcp_call(surface, &tmp.path().join("server"), "backup", &args);
        let text = reply.to_string();
        let refused = match surface {
            "v1" => "tool_not_allowed_for_role",
            _ => "backup_restore_person_only",
        };
        assert!(
            text.contains(refused),
            "{surface}: a made-up person over MCP is refused: {text}"
        );
        assert!(
            !data.join("wefton.db").exists(),
            "{surface}: the refused restore writes nothing"
        );
    }
}

/// the failure, both surfaces: MCP `setup` without an actor runs no setup.
#[test]
fn real_iso_personask_r3_mcp_setup_without_actor_refused() {
    for surface in ["v1", "legacy"] {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        let reply = mcp_call(surface, &server, "setup", &[]);
        let text = reply.to_string();
        let refused = match surface {
            "v1" => "tool_not_allowed_for_role",
            _ => "setup_person_only",
        };
        assert!(
            text.contains(refused),
            "{surface}: MCP setup without an actor is refused: {text}"
        );
        assert!(
            !server.join("wefton.db").exists(),
            "{surface}: the refused setup writes nothing"
        );
    }
}

/// the failure, both surfaces: MCP `setup` with a made-up `--actor human:x`
/// is refused all the same.
#[test]
fn real_iso_personask_r3_mcp_setup_fake_actor_refused() {
    for surface in ["v1", "legacy"] {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        let reply = mcp_call(surface, &server, "setup", &["--actor", "human:made-up"]);
        let text = reply.to_string();
        let refused = match surface {
            "v1" => "tool_not_allowed_for_role",
            _ => "setup_person_only",
        };
        assert!(
            text.contains(refused),
            "{surface}: a made-up person over MCP is refused: {text}"
        );
        assert!(
            !server.join("wefton.db").exists(),
            "{surface}: the refused setup writes nothing"
        );
    }
}

/// the failure on the v1 surface: `project` is offered to the role, so a
/// made-up `--actor human:x` over MCP reaches the one person gate
/// and is refused there (`leader_required`: only the leader arm
/// remains); the stored link is unchanged.
#[test]
fn real_iso_personask_r3_mcp_v1_project_move_fake_actor_refused() {
    use std::os::unix::fs::PermissionsExt;
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let output = wefton_testkit::git::command()
            .current_dir(&repo)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    git(&["add", "one.txt"]);
    git(&["commit", "-qm", "one"]);
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    // Sandbox activation without a container runtime: stand-in
    // podman/bwrap on the path, like the project open tests.
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        wefton_testkit::exec_fixture::write_executable(
            &bin.join(name),
            b"#!/bin/sh\nexit 0\n",
            0o755,
        )
        .unwrap();
    }
    let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .current_dir(&repo)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args([
            "--exact",
            "n01_project_open_cli::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
        .env("WEFTON_TEST_SANDBOX_DATA", &data)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "sandbox init: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let roots = data.join("sandbox/approved-roots.json");
    std::fs::write(&roots, serde_json::json!({"write": [root]}).to_string()).unwrap();
    std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600)).unwrap();
    let open = crate::harness::ext::wefton_command()
        .current_dir(&repo)
        .env_remove("WEFTON_AGENT_ID")
        .arg("project")
        .arg("open")
        .arg("--repo")
        .arg(&repo)
        .arg("--actor")
        .arg("human:test")
        .arg("--data-dir")
        .arg(&data)
        .output()
        .unwrap();
    assert!(
        open.status.success(),
        "open: {}",
        String::from_utf8_lossy(&open.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&open.stdout).unwrap();
    let id = report["id"].as_str().unwrap().to_owned();
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let reply = mcp_call(
        "v1",
        &data,
        "project",
        &[
            "move",
            "--project",
            &id,
            "--repo",
            elsewhere.to_str().unwrap(),
            "--actor",
            "human:made-up",
        ],
    );
    let text = reply.to_string();
    assert!(
        text.contains("leader_required"),
        "a made-up person over v1 MCP is refused at the person gate: {text}"
    );
    // The link is unchanged: opening at the old path reopens the
    // same project.
    let reopened = crate::harness::ext::wefton_command()
        .current_dir(&repo)
        .env_remove("WEFTON_AGENT_ID")
        .arg("project")
        .arg("open")
        .arg("--repo")
        .arg(&repo)
        .arg("--actor")
        .arg("human:test")
        .arg("--data-dir")
        .arg(&data)
        .output()
        .unwrap();
    assert!(
        reopened.status.success(),
        "reopen: {}",
        String::from_utf8_lossy(&reopened.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&reopened.stdout).unwrap();
    assert_eq!(report["id"].as_str(), Some(id.as_str()));
}

/// `backup restore` takes the `--actor=` form like its siblings.
#[test]
fn real_iso_personask_r3_restore_actor_equals_form() {
    let tmp = tempfile::tempdir().unwrap();
    let (backup, key) = legacy_backup(tmp.path());
    let data = tmp.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let output = crate::harness::ext::wefton_command()
        .arg("backup")
        .arg("restore")
        .arg(&backup)
        .arg("--data-dir")
        .arg(&data)
        .arg("--key-file")
        .arg(&key)
        .arg("--accept-unverified")
        .arg("--actor=human:tester")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the equals form restores: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let restored = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    let value: String = restored
        .query_row("SELECT value FROM example", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "legacy");
}

/// A completed restore whose acceptance never landed is completed
/// by the refused rerun: the rerun still refuses (the target is not
/// empty), but the explicit re-acceptance lands the record.
#[test]
fn real_iso_personask_r3_restore_repairs_lost_acceptance() {
    let tmp = tempfile::tempdir().unwrap();
    let (backup, key) = legacy_backup(tmp.path());
    let data = tmp.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let run = || {
        crate::harness::ext::wefton_command()
            .arg("backup")
            .arg("restore")
            .arg(&backup)
            .arg("--data-dir")
            .arg(&data)
            .arg("--key-file")
            .arg(&key)
            .arg("--accept-unverified")
            .arg("--actor")
            .arg("human:tester")
            .output()
            .unwrap()
    };
    assert!(run().status.success());
    assert!(
        std::fs::read_to_string(data.join("audit.log"))
            .unwrap()
            .contains("backup.restore.accepted_unverified")
    );
    std::fs::remove_file(data.join("audit.log")).unwrap();
    let again = run();
    assert!(!again.status.success());
    assert!(
        String::from_utf8_lossy(&again.stderr).contains("not empty"),
        "the rerun still refuses the non-empty target"
    );
    assert!(
        std::fs::read_to_string(data.join("audit.log"))
            .unwrap()
            .contains("backup.restore.accepted_unverified"),
        "the refused rerun completes the acceptance"
    );
}
