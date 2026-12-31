//! Legacy backups, key handling, config roundtrip, and failure lines.
use super::*;

#[test]
fn int_f_storage_39_cli_verify_optional_warnings_present() {
    let (_root, base) = fixture_base("warnings-present");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    let compared = base.join("compared");
    for dir in [&backup, &compared] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    write_signed_backup(&backup, &valid_backup_entries());
    std::fs::write(compared.join("sentinel.txt"), b"sentinel").unwrap();
    let before: Vec<_> = std::fs::read_dir(&compared)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, Some(&compared));
    assert!(
        verified.is_ok(),
        "a valid backup must verify with warnings: {:?}",
        verified.as_ref().err()
    );
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], true);
    let warnings = verdict["warnings"].as_array().unwrap();
    assert!(
        warnings.contains(&serde_json::Value::String(
            "not backed up and not classified: sentinel.txt".to_string()
        )),
        "warnings must name the unclassified sentinel, got {}",
        String::from_utf8_lossy(&out)
    );
    let after: Vec<_> = std::fs::read_dir(&compared)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(
        before, after,
        "verification must not write the comparison directory"
    );
}

fn sign_legacy_entries(entries: &[(&str, Vec<u8>)]) -> serde_json::Value {
    let files: Vec<serde_json::Value> = entries
        .iter()
        .map(|(name, bytes)| {
            serde_json::json!({"name": name, "sha256": hex(&Sha256::digest(bytes)), "bytes": bytes.len()})
        })
        .collect();
    let body = serde_json::json!({"createdAt": "2026-11-18T00:00:00.000Z", "files": files});
    let mut mac = Hmac::<Sha256>::new_from_slice(&KEY).unwrap();
    mac.update(&serde_json::to_vec(&body).unwrap());
    serde_json::json!({"createdAt": body["createdAt"], "files": files, "hmac": hex(&mac.finalize().into_bytes())})
}

fn write_legacy_backup(dir: &Path, entries: &[(&str, Vec<u8>)]) {
    for (name, bytes) in entries {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
    }
    let manifest = sign_legacy_entries(entries);
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn legacy_backup_entries() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("state.sqlite", b"sqlite-state".to_vec()),
        ("backup.key", KEY.to_vec()),
    ]
}

#[test]
fn int_f_storage_39_new_backup_carries_no_key_and_records_fingerprint() {
    let (_root, base) = fixture_base("no-key-in-backup");
    let data = base.join("data");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    for dir in [&data, &backup] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    seed_root_db(&data, "no-key-kept");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(
        created.is_ok(),
        "create must succeed: {:?}",
        created.as_ref().err()
    );
    assert!(
        !backup.join("backup.key").exists(),
        "the integrity key must never go into the backup"
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(backup.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest.as_object().unwrap().len(), 10);
    assert_eq!(manifest["format"], serde_json::json!(1));
    assert!(manifest["weftonVersion"].is_string());
    assert!(manifest["storeFormat"].is_number());
    assert!(manifest["auditCut"].is_object());
    // The manifest always carries the left-out list, empty here.
    assert_eq!(manifest["skipped"], serde_json::json!([]));
    assert_eq!(manifest["skippedOverflow"], serde_json::json!(0));
    assert_eq!(
        manifest["keyFingerprint"].as_str().unwrap(),
        key_fingerprint()
    );
    assert!(
        manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["name"] != "backup.key")
    );
}

#[test]
fn int_f_storage_39_cli_verify_wrong_key_fingerprint_refused() {
    let (_root, base) = fixture_base("wrong-key");
    let data = base.join("data");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    let other = base.join("other.key");
    for dir in [&data, &backup] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    std::fs::write(&other, [9; 32]).unwrap();
    seed_root_db(&data, "wrong-key-kept");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(
        created.is_ok(),
        "create must succeed: {:?}",
        created.as_ref().err()
    );
    let (_, verified) = run_verify(&context, &backup, &other, None);
    let error = verified.expect_err("a wrong key must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("fingerprint") && error.message.contains("指紋"),
        "wrong key refusal must be bilingual: {}",
        error.message
    );
    let dest = base.join("dest");
    std::fs::create_dir(&dest).unwrap();
    let (_, restored) = run_restore(&context, &backup, &dest, &other);
    let error = restored.expect_err("restore with a wrong key must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("fingerprint"),
        "wrong key restore refusal must name the fingerprint: {}",
        error.message
    );
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
}

#[test]
fn int_f_storage_39_cli_missing_key_file_refused_with_keygen_help() {
    let (_root, base) = fixture_base("missing-key");
    let data = base.join("data");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    let missing = base.join("missing.key");
    for dir in [&data, &backup] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    seed_root_db(&data, "missing-key-kept");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &missing);
    let error = created.expect_err("create without a key file must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    #[cfg(windows)]
    const EXPECTED_KEYGEN_HELP: &str = "RNGCryptoServiceProvider";
    #[cfg(not(windows))]
    const EXPECTED_KEYGEN_HELP: &str = "head -c 32 /dev/urandom";
    assert!(
        error.message.contains("at least 32 random bytes")
            && error.message.contains(EXPECTED_KEYGEN_HELP),
        "missing key refusal must document key creation: {}",
        error.message
    );
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(
        created.is_ok(),
        "create must succeed: {:?}",
        created.as_ref().err()
    );
    let (_, verified) = run_verify(&context, &backup, &missing, None);
    let error = verified.expect_err("verify without a key file must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("at least 32 random bytes"),
        "verify key refusal must document key creation: {}",
        error.message
    );
    let dest = base.join("dest");
    std::fs::create_dir(&dest).unwrap();
    let (_, restored) = run_restore(&context, &backup, &dest, &missing);
    let error = restored.expect_err("restore without a key file must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("at least 32 random bytes"),
        "restore key refusal must document key creation: {}",
        error.message
    );
}

#[test]
fn int_f_storage_39_cli_short_key_file_refused() {
    let (_root, base) = fixture_base("short-key");
    let data = base.join("data");
    let backup = base.join("backup");
    let short = base.join("short.key");
    for dir in [&data, &backup] {
        std::fs::create_dir(dir).unwrap();
    }
    std::fs::write(&short, [1; 16]).unwrap();
    seed_root_db(&data, "short-key-kept");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &short);
    let error = created.expect_err("a short key file must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("32"),
        "short key refusal must name the minimum: {}",
        error.message
    );
}

#[test]
fn int_f_storage_39_legacy_backup_reported_not_provable() {
    let (_root, base) = fixture_base("legacy-report");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    write_legacy_backup(&backup, &legacy_backup_entries());
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    let error = verified.expect_err("a legacy backup must not verify");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    assert!(
        verdict["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|problem| {
                problem.as_str().is_some_and(|text| {
                    text.starts_with(
                        "integrity not provable: this backup was made by an older version",
                    )
                })
            }),
        "legacy backup must be reported not provable, got {}",
        String::from_utf8_lossy(&out)
    );
}

#[test]
fn int_f_storage_39_legacy_tamper_resigned_with_embedded_key_not_provable() {
    let (_root, base) = fixture_base("legacy-tamper");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    write_legacy_backup(&backup, &legacy_backup_entries());
    let forged = b"forged-payload".to_vec();
    std::fs::write(backup.join("state.sqlite"), &forged).unwrap();
    let manifest_bytes = std::fs::read(backup.join("manifest.json")).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes).unwrap();
    for entry in manifest["files"].as_array_mut().unwrap() {
        if entry["name"] == "state.sqlite" {
            entry["sha256"] = serde_json::Value::String(hex(&Sha256::digest(&forged)));
            entry["bytes"] = serde_json::Value::Number(serde_json::Number::from(forged.len()));
        }
    }
    let embedded = std::fs::read(backup.join("backup.key")).unwrap();
    let body = serde_json::json!({"createdAt": manifest["createdAt"], "files": manifest["files"]});
    let mut mac = Hmac::<Sha256>::new_from_slice(&embedded).unwrap();
    mac.update(&serde_json::to_vec(&body).unwrap());
    manifest["hmac"] = serde_json::Value::String(hex(&mac.finalize().into_bytes()));
    std::fs::write(backup.join("manifest.json"), manifest.to_string()).unwrap();
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    let error = verified
        .expect_err("a tampered legacy backup re-signed with its embedded key must not verify");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    assert!(
        verdict["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|problem| {
                problem
                    .as_str()
                    .is_some_and(|text| text.starts_with("integrity not provable"))
            }),
        "tampered legacy backup must be reported not provable, got {}",
        String::from_utf8_lossy(&out)
    );
}

#[test]
fn int_f_storage_39_legacy_restore_needs_accept_unverified() {
    let (_root, base) = fixture_base("legacy-restore");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    let dest = base.join("dest");
    let accepted = base.join("accepted");
    for dir in [&backup, &dest, &accepted] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    write_legacy_backup(&backup, &legacy_backup_entries());
    let context = context_for(base.join("data"));
    let (_, refused) = run_restore(&context, &backup, &dest, &key);
    let error = refused.expect_err("legacy restore without the flag must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("--accept-unverified"),
        "legacy restore refusal must name the flag: {}",
        error.message
    );
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    let (_, restored) = run_restore_flags(
        &context,
        &backup,
        &accepted,
        &key,
        &["--accept-unverified", "--actor", "human:tester"],
    );
    assert!(
        restored.is_ok(),
        "legacy restore with the flag must succeed: {:?}",
        restored.as_ref().err()
    );
    assert_eq!(
        std::fs::read(accepted.join("wefton.db")).unwrap(),
        b"sqlite-state"
    );
    assert!(
        !accepted.join("backup.key").exists(),
        "the embedded key must not be restored into the data directory"
    );
}

#[test]
fn int_f_storage_39_config_and_runtime_list_roundtrip() {
    use base64::Engine as _;
    use ring::signature::KeyPair as _;
    let (_root, base) = fixture_base("config-roundtrip");
    let data = base.join("data");
    let backup = base.join("backup");
    let restored = base.join("restored");
    let key = base.join("backup.key");
    for dir in [&data, &backup, &restored] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    seed_root_db(&data, "config-kept");
    let sandbox = br#"{"kind":"container","runtime":"bubblewrap"}"#.to_vec();
    let red_list = b"deny-me\n".to_vec();
    let system_random = ring::rand::SystemRandom::new();
    let generated = ring::signature::Ed25519KeyPair::generate_pkcs8(&system_random).unwrap();
    let signer = ring::signature::Ed25519KeyPair::from_pkcs8(generated.as_ref()).unwrap();
    let payload = br#"{"version":1,"runtimes":[]}"#.to_vec();
    let signature = signer.sign(&payload);
    let envelope = serde_json::json!({
        "key_id": "test-list-key",
        "payload": base64::engine::general_purpose::STANDARD.encode(&payload),
        "signature": base64::engine::general_purpose::STANDARD.encode(signature.as_ref()),
    });
    let envelope_bytes = serde_json::to_vec(&envelope).unwrap();
    let sequence = b"7\n".to_vec();
    std::fs::write(data.join("sandbox.json"), &sandbox).unwrap();
    std::fs::write(data.join("red-list.txt"), &red_list).unwrap();
    std::fs::create_dir(data.join("runtimes")).unwrap();
    std::fs::write(
        data.join("runtimes").join("runtime-list.json"),
        &envelope_bytes,
    )
    .unwrap();
    std::fs::write(data.join("runtimes").join("runtime-list.seq"), &sequence).unwrap();
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(
        created.is_ok(),
        "create must succeed: {:?}",
        created.as_ref().err()
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(backup.join("manifest.json")).unwrap()).unwrap();
    for name in [
        "sandbox.json",
        "red-list.txt",
        "runtimes/runtime-list.json",
        "runtimes/runtime-list.seq",
    ] {
        assert!(
            manifest["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|file| file["name"] == name),
            "{name} must be in the backup set"
        );
    }
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_ok(),
        "a backup with config files must verify: {:?} {}",
        verified.as_ref().err(),
        String::from_utf8_lossy(&out)
    );
    let (_, restored_result) = run_restore(&context, &backup, &restored, &key);
    assert!(
        restored_result.is_ok(),
        "restore must succeed: {:?}",
        restored_result.as_ref().err()
    );
    assert_eq!(
        std::fs::read(restored.join("sandbox.json")).unwrap(),
        sandbox
    );
    assert_eq!(
        std::fs::read(restored.join("red-list.txt")).unwrap(),
        red_list
    );
    let restored_envelope =
        std::fs::read(restored.join("runtimes").join("runtime-list.json")).unwrap();
    assert_eq!(restored_envelope, envelope_bytes);
    assert_eq!(
        std::fs::read(restored.join("runtimes").join("runtime-list.seq")).unwrap(),
        sequence
    );
    let list_key = wefton_contracts::runtime_list::verify::ListKey {
        key_id: "test-list-key".into(),
        public_key: signer.public_key().as_ref().to_vec(),
    };
    let opened =
        wefton_contracts::runtime_list::verify::open_envelope(&restored_envelope, &[list_key]);
    assert_eq!(opened.unwrap(), payload);
    let mut tampered = restored_envelope.clone();
    let last = tampered.len() - 2;
    tampered[last] ^= 0x01;
    let rejected = wefton_contracts::runtime_list::verify::open_envelope(
        &tampered,
        &[wefton_contracts::runtime_list::verify::ListKey {
            key_id: "test-list-key".into(),
            public_key: signer.public_key().as_ref().to_vec(),
        }],
    );
    assert!(
        rejected.is_err(),
        "the restored runtime list must still go through its signature check"
    );
}

#[test]
fn int_f_storage_39_cli_verify_optional_warnings_omitted() {
    let (_root, base) = fixture_base("warnings-omitted");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    write_signed_backup(&backup, &valid_backup_entries());
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_ok(),
        "a valid backup must verify: {:?}",
        verified.as_ref().err()
    );
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], true);
    assert!(
        verdict.get("warnings").is_none(),
        "warnings must be omitted without --data-dir, got {}",
        String::from_utf8_lossy(&out)
    );
}

/// Case 1: a legacy backup that carries its own key. The human
/// message is the fixed first line plus one bilingual problem line with no
/// duplication of either language; the JSON details keep the machine code.
#[test]
fn int_f_storage_39_cli_verify_failure_lines_legacy() {
    let (_root, base) = fixture_base("failure-lines-legacy");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    write_legacy_backup(&backup, &legacy_backup_entries());
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    let error = verified.expect_err("a legacy backup must not verify");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    let expected_problem = "integrity not provable: this backup was made by an older version and carries its own key; create a new backup / 完整性無法證明：此備份由舊版建立且內含金鑰，請建立新的備份";
    assert_eq!(
        error.message,
        format!("backup verification failed / 備份驗證失敗\n{expected_problem}"),
        "legacy failure must use the fixed first line plus one bilingual line"
    );
    let lines: Vec<&str> = error.message.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], "backup verification failed / 備份驗證失敗");
    assert_eq!(lines[1], expected_problem);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    assert_eq!(verdict["problems"].as_array().unwrap().len(), 1);
    assert_eq!(verdict["problems"][0].as_str().unwrap(), expected_problem);
    let codes = verdict["problemCodes"].as_array().unwrap();
    assert_eq!(codes.len(), 1);
    assert_eq!(codes[0].as_str().unwrap(), "legacy_key_embedded");
    let details = &error.details;
    match &details["reason"] {
        wefton_foundation::core_error::JsonValue::String(reason) => {
            assert_eq!(reason, "backup_verify_failed")
        }
        other => panic!("reason is not text: {other:?}"),
    }
    match details.get("problemCodes") {
        Some(wefton_foundation::core_error::JsonValue::Array(codes)) => {
            assert_eq!(codes.len(), 1);
            match &codes[0] {
                wefton_foundation::core_error::JsonValue::String(code) => {
                    assert_eq!(code, "legacy_key_embedded")
                }
                other => panic!("problem code is not text: {other:?}"),
            }
        }
        other => panic!("details must carry problemCodes: {other:?}"),
    }
    assert!(
        !error.message.contains("legacy_key_embedded")
            && !error.message.contains("backup_verify_failed"),
        "human text must not carry reason ids: {}",
        error.message
    );
}

/// Case 2: a wrong key. The refusal stays a single bilingual line
/// with no internal codes or reason ids; the JSON details carry the code.
#[test]
fn int_f_storage_39_cli_verify_failure_lines_wrong_key() {
    let (_root, base) = fixture_base("failure-lines-wrong-key");
    let data = base.join("data");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    let other = base.join("other.key");
    for dir in [&data, &backup] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    std::fs::write(&other, [9; 32]).unwrap();
    seed_root_db(&data, "failure-lines-wrong-key");
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(
        created.is_ok(),
        "create must succeed: {:?}",
        created.as_ref().err()
    );
    let (out, verified) = run_verify(&context, &backup, &other, None);
    let error = verified.expect_err("a wrong key must be refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "backup key does not match this backup: key fingerprint mismatch / 備份金鑰與此備份不符：金鑰指紋不符",
        "wrong-key refusal must stay one bilingual line"
    );
    assert!(
        out.is_empty(),
        "a wrong key writes no verdict JSON, got {}",
        String::from_utf8_lossy(&out)
    );
    match error.details.get("problemCodes") {
        Some(wefton_foundation::core_error::JsonValue::Array(codes)) => {
            assert_eq!(codes.len(), 1);
            match &codes[0] {
                wefton_foundation::core_error::JsonValue::String(code) => {
                    assert_eq!(code, "key_mismatch")
                }
                other => panic!("problem code is not text: {other:?}"),
            }
        }
        other => panic!("wrong-key details must carry problemCodes: {other:?}"),
    }
    match &error.details["reason"] {
        wefton_foundation::core_error::JsonValue::String(reason) => {
            assert_eq!(reason, "backup_verify_failed")
        }
        other => panic!("reason is not text: {other:?}"),
    }
    assert!(
        !error.message.contains("key_mismatch")
            && !error.message.contains("backup_verify_failed")
            && !error.message.contains("INVALID_INPUT"),
        "human text must not carry codes or reason ids: {}",
        error.message
    );
}

/// Case 3: a payload that cannot be read. The human line is
/// bilingual with no internal error code; the JSON details keep the code.
#[test]
fn int_f_storage_39_cli_verify_failure_lines_unreadable_payload() {
    let (_root, base) = fixture_base("failure-lines-unreadable");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    write_signed_backup(&backup, &[("state.sqlite", b"sqlite-state".to_vec())]);
    std::fs::remove_file(backup.join("state.sqlite")).unwrap();
    std::fs::create_dir(backup.join("state.sqlite")).unwrap();
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    let error = verified.expect_err("an unreadable payload must not verify");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    let expected_problem = "unreadable: state.sqlite / 無法讀取：state.sqlite";
    assert_eq!(
        error.message,
        format!("backup verification failed / 備份驗證失敗\n{expected_problem}"),
        "unreadable failure must use the fixed first line plus one bilingual line"
    );
    assert!(
        !error.message.contains('(') && !error.message.contains("FORBIDDEN"),
        "human text must not carry the internal error code: {}",
        error.message
    );
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    assert_eq!(verdict["problems"][0].as_str().unwrap(), expected_problem);
    let stdout_code = verdict["problemCodes"][0].as_str().unwrap().to_owned();
    assert!(
        stdout_code.starts_with("unreadable:"),
        "stdout JSON must carry the unreadable code, got {stdout_code}"
    );
    match error.details.get("problemCodes") {
        Some(wefton_foundation::core_error::JsonValue::Array(codes)) => {
            assert_eq!(codes.len(), 1);
            match &codes[0] {
                wefton_foundation::core_error::JsonValue::String(code) => assert_eq!(
                    code, &stdout_code,
                    "details and stdout JSON must agree on the code"
                ),
                other => panic!("problem code is not text: {other:?}"),
            }
        }
        other => panic!("details must carry problemCodes: {other:?}"),
    }
}
