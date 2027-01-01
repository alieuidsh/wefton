use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::fs;

#[path = "backup_restore_usage.rs"]
mod usage_and_selection;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn fingerprint(key_bytes: &[u8; 32]) -> String {
    wefton_storage::st_backup::backup_key_fingerprint(
        &wefton_storage::st_backup::backup_key(key_bytes).unwrap(),
    )
}

fn write_new_manifest(backup: &std::path::Path, entries: &[&str], key_bytes: &[u8; 32]) {
    let entry = |name: &str| {
        let bytes = fs::read(backup.join(name)).unwrap();
        serde_json::json!({"name": name, "sha256": hex(&Sha256::digest(&bytes)), "bytes": bytes.len()})
    };
    let files: Vec<_> = entries.iter().map(|name| entry(name)).collect();
    let data_to_sign = serde_json::json!({"createdAt": "2026-11-18T00:00:00.000Z", "files": files, "keyFingerprint": fingerprint(key_bytes)});
    let mut mac = Hmac::<Sha256>::new_from_slice(key_bytes).unwrap();
    mac.update(&serde_json::to_vec(&data_to_sign).unwrap());
    let manifest = serde_json::json!({"createdAt": data_to_sign["createdAt"], "files": data_to_sign["files"], "keyFingerprint": data_to_sign["keyFingerprint"], "hmac": hex(&mac.finalize().into_bytes())});
    fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

#[test]
fn restore_writer_format() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backup");
    let data = tmp.path().join("data");
    fs::create_dir(&backup).unwrap();
    fs::create_dir(&data).unwrap();
    let db = rusqlite::Connection::open(backup.join("state.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('saved');")
        .unwrap();
    drop(db);
    let key = tmp.path().join("key");
    fs::write(&key, [3u8; 32]).unwrap();
    assert!(
        !backup.join("backup.key").exists(),
        "new backups must not carry the integrity key"
    );
    write_new_manifest(&backup, &["state.sqlite"], &[3u8; 32]);
    let run = || {
        crate::harness::ext::wefton_command()
            .arg("backup")
            .arg("restore")
            .arg(&backup)
            .arg("--data-dir")
            .arg(&data)
            .arg("--key-file")
            .arg(&key)
            .status()
            .unwrap()
    };
    assert!(run().success());
    let restored = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    let value: String = restored
        .query_row("SELECT value FROM example", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "saved");
    assert!(!data.join("secret.key").exists());
    assert!(!data.join("backup.key").exists());
    assert!(!run().success());
    let audit_data = tmp.path().join("audit-data");
    fs::create_dir(&audit_data).unwrap();
    fs::write(backup.join("audit.jsonl"), b"audit\n").unwrap();
    write_new_manifest(&backup, &["state.sqlite", "audit.jsonl"], &[3u8; 32]);
    let audit_run = || {
        crate::harness::ext::wefton_command()
            .arg("backup")
            .arg("restore")
            .arg(&backup)
            .arg("--data-dir")
            .arg(&audit_data)
            .arg("--key-file")
            .arg(&key)
            .status()
            .unwrap()
    };
    assert!(audit_run().success());
    assert_eq!(fs::read(audit_data.join("audit.log")).unwrap(), b"audit\n");
    assert!(!audit_run().success());
}

#[test]
fn restore_legacy_backup_needs_accept_unverified() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backup");
    let data = tmp.path().join("data");
    let accepted = tmp.path().join("accepted");
    for dir in [&backup, &data, &accepted] {
        fs::create_dir(dir).unwrap();
    }
    let db = rusqlite::Connection::open(backup.join("state.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('legacy');")
        .unwrap();
    drop(db);
    let key = tmp.path().join("key");
    fs::write(&key, [3u8; 32]).unwrap();
    fs::write(backup.join("backup.key"), [3u8; 32]).unwrap();
    let entry = |name: &str| {
        let bytes = fs::read(backup.join(name)).unwrap();
        serde_json::json!({"name": name, "sha256": hex(&Sha256::digest(&bytes)), "bytes": bytes.len()})
    };
    let data_to_sign = serde_json::json!({"createdAt": "2026-11-18T00:00:00.000Z", "files": [entry("state.sqlite"), entry("backup.key")]});
    let mut mac = Hmac::<Sha256>::new_from_slice(&[3u8; 32]).unwrap();
    mac.update(&serde_json::to_vec(&data_to_sign).unwrap());
    let manifest = serde_json::json!({"createdAt": data_to_sign["createdAt"], "files": data_to_sign["files"], "hmac": hex(&mac.finalize().into_bytes())});
    fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let run = |target: &std::path::Path, extra: &[&str]| {
        let mut command = crate::harness::ext::wefton_command();
        command
            .arg("backup")
            .arg("restore")
            .arg(&backup)
            .arg("--data-dir")
            .arg(target)
            .arg("--key-file")
            .arg(&key);
        for flag in extra {
            command.arg(flag);
        }
        command.output().unwrap()
    };
    let refused = run(&data, &[]);
    assert!(!refused.status.success());
    assert_eq!(fs::read_dir(&data).unwrap().count(), 0);
    // The first refusal names the whole way in: the flag and the
    // person's actor, so no second refusal follows.
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        text.contains("--accept-unverified --actor human:<name>"),
        "{text}"
    );
    // Accepting an unverified backup is a person's act. An agent,
    // and a caller without a human actor, are refused with the command
    // for the person; nothing is read or written.
    for extra in [
        vec!["--accept-unverified"],
        vec!["--accept-unverified", "--actor", "agent:lead-1"],
    ] {
        let output = run(&data, &extra);
        assert!(!output.status.success(), "{extra:?}");
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains("only a person on the host can restore an unverified backup"),
            "{text}"
        );
        assert!(
            text.contains("--accept-unverified --actor human:<name>"),
            "the refusal names the person's command: {text}"
        );
    }
    assert_eq!(fs::read_dir(&data).unwrap().count(), 0);
    let output = run(
        &accepted,
        &["--accept-unverified", "--actor", "human:tester"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .contains("accepted unverified backup as human:tester"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let restored = rusqlite::Connection::open(accepted.join("wefton.db")).unwrap();
    let value: String = restored
        .query_row("SELECT value FROM example", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "legacy");
    assert!(
        !accepted.join("backup.key").exists(),
        "the embedded key must not be restored into the data directory"
    );
    // The acceptance leaves a trace in the restored store itself.
    let audit = fs::read_to_string(accepted.join("audit.log")).unwrap();
    assert!(
        audit.contains("backup.restore.accepted_unverified"),
        "{audit}"
    );
    assert!(audit.contains("human:tester"), "{audit}");
}

/// A refusal never prints a command that is
/// refused. Refuse the unverified restore, take the refusal's printed
/// `wefton backup restore ...` command, fill in a name, paste it
/// exactly, and the restore works with its audit trace.
#[test]
fn w16_restore_printed_command_restores() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backup");
    let data = tmp.path().join("data");
    for dir in [&backup, &data] {
        fs::create_dir(dir).unwrap();
    }
    let db = rusqlite::Connection::open(backup.join("state.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('legacy');")
        .unwrap();
    drop(db);
    let key = tmp.path().join("key");
    fs::write(&key, [3u8; 32]).unwrap();
    fs::write(backup.join("backup.key"), [3u8; 32]).unwrap();
    let entry = |name: &str| {
        let bytes = fs::read(backup.join(name)).unwrap();
        serde_json::json!({"name": name, "sha256": hex(&Sha256::digest(&bytes)), "bytes": bytes.len()})
    };
    let data_to_sign = serde_json::json!({"createdAt": "2026-11-18T00:00:00.000Z", "files": [entry("state.sqlite"), entry("backup.key")]});
    let mut mac = Hmac::<Sha256>::new_from_slice(&[3u8; 32]).unwrap();
    mac.update(&serde_json::to_vec(&data_to_sign).unwrap());
    let manifest = serde_json::json!({"createdAt": data_to_sign["createdAt"], "files": data_to_sign["files"], "hmac": hex(&mac.finalize().into_bytes())});
    fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let refused = crate::harness::ext::wefton_command()
        .arg("backup")
        .arg("restore")
        .arg(&backup)
        .arg("--data-dir")
        .arg(&data)
        .arg("--key-file")
        .arg(&key)
        .arg("--accept-unverified")
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        text.contains("only a person on the host can restore an unverified backup"),
        "{text}"
    );
    let printed = text
        .split('`')
        .find(|part| part.starts_with("wefton backup restore "))
        .unwrap_or_else(|| panic!("the refusal prints the person's command: {text}"));
    assert!(!printed.contains('\n'), "{printed:?}");
    let program = wefton_foundation::next_command::quote_posix(env!("CARGO_BIN_EXE_wefton"), true);
    let line = printed
        .replacen("wefton", &program, 1)
        .replace("human:<name>", "human:tester");
    let mut pasted = wefton_testkit::command_from("/bin/sh");
    pasted
        .arg("-c")
        .arg(&line)
        .env(wefton_testkit::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_TEST_FETCH_TABLE", "loopback-only");
    let pasted = pasted.output().unwrap();
    assert!(
        pasted.status.success(),
        "pasted: {line}\n{}",
        String::from_utf8_lossy(&pasted.stderr)
    );
    let restored = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    let value: String = restored
        .query_row("SELECT value FROM example", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "legacy");
    let audit = fs::read_to_string(data.join("audit.log")).unwrap();
    assert!(
        audit.contains("backup.restore.accepted_unverified") && audit.contains("human:tester"),
        "{audit}"
    );
}

#[test]
fn verify_legacy_backup_reports_not_provable() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backup");
    fs::create_dir(&backup).unwrap();
    fs::write(backup.join("state.sqlite"), b"sqlite-state").unwrap();
    let key = tmp.path().join("key");
    fs::write(&key, [3u8; 32]).unwrap();
    fs::write(backup.join("backup.key"), [3u8; 32]).unwrap();
    let entry = |name: &str| {
        let bytes = fs::read(backup.join(name)).unwrap();
        serde_json::json!({"name": name, "sha256": hex(&Sha256::digest(&bytes)), "bytes": bytes.len()})
    };
    let data_to_sign = serde_json::json!({"createdAt": "2026-11-18T00:00:00.000Z", "files": [entry("state.sqlite"), entry("backup.key")]});
    let mut mac = Hmac::<Sha256>::new_from_slice(&[3u8; 32]).unwrap();
    mac.update(&serde_json::to_vec(&data_to_sign).unwrap());
    let manifest = serde_json::json!({"createdAt": data_to_sign["createdAt"], "files": data_to_sign["files"], "hmac": hex(&mac.finalize().into_bytes())});
    fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let output = crate::harness::ext::wefton_command()
        .arg("backup")
        .arg("verify")
        .arg(&backup)
        .arg("--key-file")
        .arg(&key)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("integrity not provable"),
        "legacy backup must be reported not provable: {stdout}"
    );
}

#[test]
fn long_key_backup_resigned_with_its_fingerprint_is_refused() {
    // A key longer than the hash block makes HMAC key on the plain hash of
    // the key, so the forgery check must hold on both sides of 64 bytes.
    for size in [32, 64, 65, 128] {
        refuse_fingerprint_resigned_backup(size);
    }
}

fn refuse_fingerprint_resigned_backup(size: usize) {
    let tmp = tempfile::tempdir().unwrap();
    let (data, backup, dest) = (
        tmp.path().join("data"),
        tmp.path().join("backup"),
        tmp.path().join("dest"),
    );
    for dir in [&data, &backup, &dest] {
        fs::create_dir(dir).unwrap();
    }
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('kept');")
        .unwrap();
    drop(db);
    let key = tmp.path().join("key");
    if size == 65 {
        // A hex key file with a trailing newline is longer than the hash block.
        fs::write(&key, format!("{}\n", hex(&[0x5a; 32]))).unwrap();
    } else {
        fs::write(&key, vec![0x5a; size]).unwrap();
    }
    assert_eq!(fs::read(&key).unwrap().len(), size);
    let wefton = |args: &[&std::ffi::OsStr]| {
        crate::harness::ext::wefton_command()
            .arg("backup")
            .args(args)
            .output()
            .unwrap()
    };
    let created = wefton(&[
        "create".as_ref(),
        "--data-dir".as_ref(),
        data.as_os_str(),
        "--output".as_ref(),
        backup.as_os_str(),
        "--key-file".as_ref(),
        key.as_os_str(),
    ]);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    fs::write(backup.join("state.sqlite"), b"forged").unwrap();
    let path = backup.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for entry in manifest["files"].as_array_mut().unwrap() {
        if entry["name"] == "state.sqlite" {
            entry["sha256"] = hex(&Sha256::digest(b"forged")).into();
            entry["bytes"] = 6.into();
        }
    }
    let recorded = manifest["keyFingerprint"].as_str().unwrap().to_owned();
    let taken: Vec<u8> = (0..recorded.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&recorded[i..i + 2], 16).unwrap())
        .collect();
    let body = serde_json::json!({"createdAt": manifest["createdAt"], "files": manifest["files"], "keyFingerprint": recorded});
    let mut mac = Hmac::<Sha256>::new_from_slice(&taken).unwrap();
    mac.update(&serde_json::to_vec(&body).unwrap());
    manifest["hmac"] = hex(&mac.finalize().into_bytes()).into();
    fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    let verified = wefton(&[
        "verify".as_ref(),
        backup.as_os_str(),
        "--key-file".as_ref(),
        key.as_os_str(),
    ]);
    assert!(
        !verified.status.success(),
        "{size}-byte key: a backup re-signed with its fingerprint must not verify"
    );
    let restored = wefton(&[
        "restore".as_ref(),
        backup.as_os_str(),
        "--data-dir".as_ref(),
        dest.as_os_str(),
        "--key-file".as_ref(),
        key.as_os_str(),
    ]);
    assert!(
        !restored.status.success(),
        "{size}-byte key: a backup re-signed with its fingerprint must not restore"
    );
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
}

// The backup once held a pinned boundary per parent folder
// for the whole publish, so an ordinary project with two worktrees exhausted
// the file limit and failed every run. The publish now holds one folder at a
// time, so even a tiny limit is plenty.
#[cfg(target_os = "linux")]
#[test]
fn backup_stays_within_a_tiny_file_limit() {
    let tmp = crate::disk_scratch::data_dir();
    let data = tmp.path().join("data");
    fs::create_dir(&data).unwrap();
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT);")
        .unwrap();
    drop(db);
    // One git worktree shape: a checkout plus the objects fanout that used to
    // multiply the held boundaries past the limit.
    let tree = data.join("worktrees").join("p").join("w");
    fs::create_dir_all(tree.join("src")).unwrap();
    fs::write(tree.join("README.md"), b"ordinary\n").unwrap();
    fs::write(tree.join("src").join("main.rs"), b"fn main() {}\n").unwrap();
    fs::create_dir_all(tree.join(".git").join("refs").join("heads")).unwrap();
    fs::write(tree.join(".git").join("HEAD"), b"ref: refs/heads/main\n").unwrap();
    fs::write(
        tree.join(".git").join("refs").join("heads").join("main"),
        b"0".repeat(40),
    )
    .unwrap();
    for fan in 0..24 {
        let dir = tree.join(".git").join("objects").join(format!("{fan:02x}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("object"), b"git-object\n").unwrap();
    }
    let key = tmp.path().join("key");
    fs::write(&key, [9u8; 32]).unwrap();
    let out = tmp.path().join("backup");
    // The installed program under a tiny file limit, through a shell so the
    // limit applies to the child alone and never to this test process.
    let template = crate::harness::ext::wefton_command();
    let mut limited = std::process::Command::new("bash");
    limited
        .arg("-c")
        .arg("ulimit -n 128; exec \"$0\" \"$@\"")
        .arg(template.get_program())
        .arg("backup")
        .arg("create")
        .arg("--output")
        .arg(&out)
        .arg("--key-file")
        .arg(&key)
        .arg("--data-dir")
        .arg(&data);
    for (name, value) in template.get_envs() {
        match value {
            Some(value) => {
                limited.env(name, value);
            }
            None => {
                limited.env_remove(name);
            }
        }
    }
    let created = limited.output().unwrap();
    assert!(
        created.status.success(),
        "backup under ulimit -n 128: {}",
        String::from_utf8_lossy(&created.stderr)
    );
    // And the backup it made is whole: verify passes and the roundtrip keeps
    // the worktree files.
    let mut verify = crate::harness::ext::wefton_command();
    verify
        .arg("backup")
        .arg("verify")
        .arg(&out)
        .arg("--key-file")
        .arg(&key)
        .arg("--data-dir")
        .arg(&data);
    let verified = verify.output().unwrap();
    assert!(
        verified.status.success(),
        "verify: {}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let dest = tmp.path().join("restored");
    let mut restore = crate::harness::ext::wefton_command();
    restore
        .arg("backup")
        .arg("restore")
        .arg(&out)
        .arg("--data-dir")
        .arg(&dest)
        .arg("--key-file")
        .arg(&key);
    let restored = restore.output().unwrap();
    assert!(
        restored.status.success(),
        "restore: {}",
        String::from_utf8_lossy(&restored.stderr)
    );
    assert_eq!(
        fs::read(dest.join("worktrees").join("p").join("w").join("README.md")).unwrap(),
        b"ordinary\n"
    );
}

// What can be made again never stops a backup. An unreadable
// file below a worktree's git folder is left out and named, and the backup
// still succeeds.
#[cfg(target_os = "linux")]
#[test]
fn unreadable_regenerable_git_entry_is_skipped_and_named() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    fs::create_dir(&data).unwrap();
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT);")
        .unwrap();
    drop(db);
    let tree = data.join("worktrees").join("p").join("w");
    let objects = tree.join(".git").join("objects").join("ab");
    fs::create_dir_all(&objects).unwrap();
    let unreadable = objects.join("c12345");
    fs::write(&unreadable, b"git-object\n").unwrap();
    fs::write(tree.join("notes.txt"), b"precious work\n").unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let key = tmp.path().join("key");
    fs::write(&key, [9u8; 32]).unwrap();
    let out = tmp.path().join("backup");
    let created = crate::harness::ext::run_wefton(
        &data,
        &[
            "backup",
            "create",
            "--output",
            out.to_str().unwrap(),
            "--key-file",
            key.to_str().unwrap(),
        ],
    );
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        created.status.success(),
        "backup with an unreadable git object: {}",
        created.stderr_str()
    );
    let entry = "worktrees/p/w/.git/objects/ab/c12345";
    assert!(
        created.stdout_str().contains(entry),
        "the left-out entry is named: {}",
        created.stdout_str()
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("manifest.json")).unwrap()).unwrap();
    let skipped = manifest
        .get("skipped")
        .and_then(|skipped| skipped.as_array())
        .cloned()
        .unwrap_or_default();
    assert!(
        skipped.iter().any(|skip| {
            skip.get("name").and_then(|name| name.as_str()) == Some(entry)
                && skip.get("reason").and_then(|reason| reason.as_str()) == Some("unreadable")
        }),
        "the manifest records the left-out entry: {skipped:?}"
    );
}

// State that cannot be made again refuses before anything
// is written, naming the path, the cause and the next step.
#[cfg(target_os = "linux")]
#[test]
fn unreadable_irreplaceable_entry_refuses_before_anything_is_written() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    fs::create_dir(&data).unwrap();
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT);")
        .unwrap();
    drop(db);
    let precious = data.join("evidence").join("notes.txt");
    fs::create_dir_all(precious.parent().unwrap()).unwrap();
    fs::write(&precious, b"precious\n").unwrap();
    fs::set_permissions(&precious, fs::Permissions::from_mode(0o000)).unwrap();
    let key = tmp.path().join("key");
    fs::write(&key, [9u8; 32]).unwrap();
    let out = tmp.path().join("backup");
    let created = crate::harness::ext::run_wefton(
        &data,
        &[
            "backup",
            "create",
            "--output",
            out.to_str().unwrap(),
            "--key-file",
            key.to_str().unwrap(),
        ],
    );
    fs::set_permissions(&precious, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        !created.status.success(),
        "an unreadable irreplaceable entry must refuse the backup"
    );
    let error = created.stderr_str();
    assert!(
        error.contains("evidence/notes.txt"),
        "the refusal names the path: {error}"
    );
    assert!(
        error.contains("permission denied"),
        "the refusal names the cause: {error}"
    );
    assert!(
        error.contains("run the backup again"),
        "the refusal names the next step: {error}"
    );
    assert!(
        !error.contains("partial files"),
        "nothing was written, so no partial files are reported: {error}"
    );
    assert_eq!(
        fs::read_dir(&out).unwrap().count(),
        0,
        "the output folder stays empty"
    );
}

// Verify and restore say the same about left-out entries as
// create did, in create's own words.
#[test]
fn verify_and_restore_report_left_out_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    fs::create_dir(&data).unwrap();
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT);")
        .unwrap();
    drop(db);
    fs::write(data.join("secret.key"), b"not a real key\n").unwrap();
    let key = tmp.path().join("key");
    fs::write(&key, [9u8; 32]).unwrap();
    let out = tmp.path().join("backup");
    let created = crate::harness::ext::run_wefton(
        &data,
        &[
            "backup",
            "create",
            "--output",
            out.to_str().unwrap(),
            "--key-file",
            key.to_str().unwrap(),
        ],
    );
    assert!(created.status.success(), "create: {}", created.stderr_str());
    assert!(
        created.stdout_str().contains("secret.key"),
        "create names the left-out key: {}",
        created.stdout_str()
    );
    let mut verify = crate::harness::ext::wefton_command();
    verify
        .arg("backup")
        .arg("verify")
        .arg(&out)
        .arg("--key-file")
        .arg(&key)
        .arg("--data-dir")
        .arg(&data);
    let verified = verify.output().unwrap();
    assert!(
        verified.status.success(),
        "verify: {}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let verdict: serde_json::Value = serde_json::from_slice(&verified.stdout).unwrap();
    let warnings = verdict
        .get("warnings")
        .and_then(|warnings| warnings.as_array())
        .cloned()
        .unwrap_or_default();
    assert!(
        warnings.iter().any(|warning| {
            warning.as_str().is_some_and(|warning| {
                warning.contains("not in this backup:") && warning.contains("secret.key")
            })
        }),
        "verify says the same: {warnings:?}"
    );
    let dest = tmp.path().join("restored");
    let mut restore = crate::harness::ext::wefton_command();
    restore
        .arg("backup")
        .arg("restore")
        .arg(&out)
        .arg("--data-dir")
        .arg(&dest)
        .arg("--key-file")
        .arg(&key);
    let restored = restore.output().unwrap();
    assert!(
        restored.status.success(),
        "restore: {}",
        String::from_utf8_lossy(&restored.stderr)
    );
    let said = String::from_utf8_lossy(&restored.stdout).into_owned();
    assert!(
        said.contains("not in this backup:") && said.contains("secret.key"),
        "restore says the same: {said}"
    );
}

#[test]
#[cfg(all(debug_assertions, target_os = "linux"))]
fn real_iso_personask_mcp_signed_restore_requires_person() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backup");
    let data = tmp.path().join("data");
    fs::create_dir(&backup).unwrap();
    fs::create_dir(&data).unwrap();
    let db = rusqlite::Connection::open(backup.join("state.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('saved');")
        .unwrap();
    drop(db);
    let key = tmp.path().join("key");
    fs::write(&key, [3u8; 32]).unwrap();
    assert!(
        !backup.join("backup.key").exists(),
        "new backups must not carry the integrity key"
    );
    write_new_manifest(&backup, &["state.sqlite"], &[3u8; 32]);
    let reply = crate::personask_r4::mcp_call(
        "legacy",
        &tmp.path().join("server"),
        "backup",
        &[
            "restore",
            backup.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
            "--key-file",
            key.to_str().unwrap(),
        ],
    );
    assert!(
        reply.to_string().contains("backup_restore_person_only"),
        "{reply}"
    );
    assert_eq!(fs::read_dir(data).unwrap().count(), 0);
}

#[test]
fn backup_legacy_retry_counts_only_the_acceptance_after_the_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backup");
    fs::create_dir(&backup).unwrap();
    let fixture = tmp.path().join("fixture");
    fs::write(&fixture, [9; 32]).unwrap();
    let db = rusqlite::Connection::open(backup.join("state.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE example(value TEXT)")
        .unwrap();
    drop(db);
    let entry = |name: &str| {
        let bytes = fs::read(backup.join(name)).unwrap();
        serde_json::json!({"name":name,"bytes":bytes.len(),"sha256":hex(&Sha256::digest(&bytes))})
    };
    let manifest = |files: Vec<serde_json::Value>, padding: usize| {
        let value = serde_json::json!({"createdAt":"2026-11-18T00:00:00.000Z","files":files,"hmac":"00".repeat(32)});
        let mut encoded = serde_json::to_vec(&value).unwrap();
        encoded.resize(encoded.len() + padding, b' ');
        fs::write(backup.join("manifest.json"), encoded).unwrap();
    };
    let run = |target: &std::path::Path| {
        crate::harness::ext::wefton_command()
            .args(["backup", "restore"])
            .arg(&backup)
            .arg("--key-file")
            .arg(&fixture)
            .arg("--data-dir")
            .arg(target)
            .args(["--accept-unverified", "--actor", "human:test"])
            .output()
            .unwrap()
    };
    // A larger file table must not make a retry silently skip the repair.
    // Padding exercises the same read limit without creating hundreds of files.
    manifest(vec![entry("state.sqlite")], 65536);
    let first = tmp.path().join("first");
    assert!(run(&first).status.success());
    let active = first.join("audit.log");
    let inherited = fs::read(&active).unwrap();
    fs::remove_file(&active).unwrap();
    assert!(!run(&first).status.success());
    assert!(
        fs::read_to_string(&active)
            .unwrap()
            .contains("accepted_unverified")
    );

    // A successful append can sit beyond the first MiB of the active log.
    // Whitespace after a valid row leaves its contents unchanged.
    let mut long = inherited.clone();
    long.pop();
    long.resize(1024 * 1024 + 1, b' ');
    long.push(b'\n');
    fs::write(&active, &long).unwrap();
    assert!(!run(&first).status.success());
    assert_eq!(fs::metadata(&active).unwrap().len(), long.len() as u64);

    // Another restore inherits the earlier acceptance in its history. Lose
    // just the new append and repeat twice. Only the first retry can add it.
    fs::write(backup.join("audit.log"), &inherited).unwrap();
    manifest(vec![entry("state.sqlite"), entry("audit.log")], 0);
    let second = tmp.path().join("second");
    assert!(run(&second).status.success());
    let active = second.join("audit.log");
    fs::write(&active, &inherited).unwrap();
    for _ in 0..2 {
        assert!(!run(&second).status.success());
        let history = fs::read_to_string(&active).unwrap();
        assert_eq!(
            history
                .matches("backup.restore.accepted_unverified")
                .count(),
            2
        );
        assert_eq!(history.matches("\"repaired\":true").count(), 1);
    }

    // A failed acceptance write still leaves completed data on disk.
    fs::write(backup.join("audit.log"), b"invalid history\n").unwrap();
    manifest(vec![entry("state.sqlite"), entry("audit.log")], 0);
    let damaged = tmp.path().join("damaged");
    let out = run(&damaged);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && error.contains("acceptance record failed"),
        "{out:?}"
    );
    assert!(
        !error.contains("remove it") && !error.contains("did not finish"),
        "{error}"
    );
    assert!(damaged.join("wefton.db").is_file());
}
