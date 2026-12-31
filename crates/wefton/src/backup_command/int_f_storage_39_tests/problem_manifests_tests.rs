//! Malformed-manifest problems and verify/restore agreement.
use super::*;

fn sign_manifest(files: serde_json::Value) -> serde_json::Value {
    let body = serde_json::json!({"createdAt": "2026-11-18T00:00:00.000Z", "files": files, "keyFingerprint": key_fingerprint()});
    let mut mac = Hmac::<Sha256>::new_from_slice(&KEY).unwrap();
    mac.update(&serde_json::to_vec(&body).unwrap());
    serde_json::json!({"createdAt": body["createdAt"], "files": files, "keyFingerprint": body["keyFingerprint"], "hmac": hex(&mac.finalize().into_bytes())})
}

fn problem_fixture(tag: &str) -> (tempfile::TempDir, PathBuf, PathBuf, GlobalContext) {
    let (root, base) = fixture_base(tag);
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    let context = context_for(base.join("data"));
    (root, backup, key, context)
}

fn assert_problem(tag: &str, setup: impl FnOnce(&Path), expected: &str) {
    let (_root, backup, key, context) = problem_fixture(tag);
    setup(&backup);
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_err(),
        "{tag} must fail verification with INTEGRITY_FAILURE"
    );
    assert_eq!(verified.unwrap_err().code, ErrorCode::IntegrityFailure);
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
                    .is_some_and(|text| text.starts_with(expected))
            }),
        "{tag} must report {expected}, got {}",
        String::from_utf8_lossy(&out)
    );
}

#[test]
fn int_f_storage_39_cli_verify_problem_manifest_unreadable() {
    assert_problem(
        "manifest-unreadable",
        |backup| {
            std::fs::create_dir(backup.join("manifest.json")).unwrap();
        },
        "manifest unreadable",
    );
}

#[test]
fn int_f_storage_39_cli_verify_problem_manifest_malformed() {
    assert_problem(
        "manifest-malformed",
        |backup| {
            std::fs::write(backup.join("manifest.json"), b"{not json").unwrap();
        },
        "manifest malformed",
    );
}

#[test]
fn int_f_storage_39_cli_verify_problem_malformed_entry() {
    assert_problem(
        "malformed-entry",
        |backup| {
            let files = serde_json::json!([{"name": "state.sqlite", "sha256": hex(b"x")}]);
            let manifest = sign_manifest(files);
            std::fs::write(backup.join("manifest.json"), manifest.to_string()).unwrap();
        },
        "manifest entry 0 malformed",
    );
}

#[test]
fn int_f_storage_39_cli_verify_problem_duplicate_entry() {
    assert_problem(
        "duplicate-entry",
        |backup| {
            let bytes = b"sqlite-state".to_vec();
            std::fs::write(backup.join("state.sqlite"), &bytes).unwrap();
            let entry = serde_json::json!({"name": "state.sqlite", "sha256": hex(&Sha256::digest(&bytes)), "bytes": bytes.len()});
            let manifest = sign_manifest(serde_json::Value::Array(vec![entry.clone(), entry]));
            std::fs::write(backup.join("manifest.json"), manifest.to_string()).unwrap();
        },
        "duplicate entry: state.sqlite",
    );
}

#[test]
fn int_f_storage_39_cli_verify_problem_missing_payload() {
    assert_problem(
        "missing-payload",
        |backup| {
            let files = serde_json::json!([
                {"name": "state.sqlite", "sha256": hex(b"missing"), "bytes": 7},
            ]);
            let manifest = sign_manifest(files);
            std::fs::write(backup.join("manifest.json"), manifest.to_string()).unwrap();
        },
        "missing: state.sqlite",
    );
}

#[test]
fn int_f_storage_39_cli_verify_problem_changed_byte_length() {
    assert_problem(
        "changed-length",
        |backup| {
            let bytes = b"sqlite-state".to_vec();
            std::fs::write(backup.join("state.sqlite"), &bytes).unwrap();

            let files = serde_json::json!([
                {"name": "state.sqlite", "sha256": hex(&Sha256::digest(&bytes)), "bytes": bytes.len() + 5},
            ]);
            let manifest = sign_manifest(files);
            std::fs::write(backup.join("manifest.json"), manifest.to_string()).unwrap();
        },
        "changed: state.sqlite",
    );
}

#[test]
fn int_f_storage_39_cli_verify_problem_malformed_jsonl_line() {
    assert_problem(
        "malformed-jsonl",
        |backup| {
            let state = b"sqlite-state".to_vec();
            let audit = b"not json\n{\"seq\":1}\n".to_vec();
            std::fs::write(backup.join("state.sqlite"), &state).unwrap();
            std::fs::write(backup.join("audit.jsonl"), &audit).unwrap();
            let files = serde_json::json!([
                {"name": "state.sqlite", "sha256": hex(&Sha256::digest(&state)), "bytes": state.len()},
                {"name": "audit.jsonl", "sha256": hex(&Sha256::digest(&audit)), "bytes": audit.len()},
            ]);
            let manifest = sign_manifest(files);
            std::fs::write(backup.join("manifest.json"), manifest.to_string()).unwrap();
        },
        "malformed: audit.jsonl line 1",
    );
}

#[test]
fn int_f_storage_39_cli_verify_problem_unexpected_file() {
    assert_problem(
        "unexpected-file",
        |backup| {
            write_signed_backup(backup, &[("state.sqlite", b"sqlite-state".to_vec())]);
            std::fs::write(backup.join("extra.txt"), b"extra").unwrap();
        },
        "unexpected: extra.txt",
    );
}

/// Every malformed manifest must be refused by both verify and restore.
/// Each case builds a backup whose manifest is invalid in exactly one
/// structural way, then runs both paths against it.
fn assert_malformed_both_ways(
    tag: &str,
    manifest: serde_json::Value,
    payload: &[(&str, Vec<u8>)],
    expected_problem: &str,
    restore_code: ErrorCode,
) {
    let (_root, base) = fixture_base(&format!("agree-{tag}"));
    let backup = base.join("backup");
    let key = base.join("backup.key");
    let dest = base.join("dest");
    for dir in [&backup, &dest] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    for (name, bytes) in payload {
        let path = backup.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
    }
    std::fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    let error = verified.expect_err(&format!("{tag} must fail verification"));
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    assert!(
        verdict["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|problem| problem
                .as_str()
                .is_some_and(|text| text.starts_with(expected_problem))),
        "{tag} must report {expected_problem}, got {}",
        String::from_utf8_lossy(&out)
    );
    let (_, restored) = run_restore(&context, &backup, &dest, &key);
    let error = restored.expect_err(&format!("{tag} must fail restore"));
    assert_eq!(error.code, restore_code);
    assert_eq!(
        std::fs::read_dir(&dest).unwrap().count(),
        0,
        "{tag} must restore nothing"
    );
}

#[test]
fn int_f_storage_39_tolerated_agreement_extra_top_level_key() {
    // Unknown keys are ignored: the MAC covers exactly createdAt, files and
    // keyFingerprint, so this extra key is unsigned, the signature still checks
    // out, and both paths accept the backup.
    let mut manifest = sign_manifest(serde_json::json!([
        {"name": "state.sqlite", "sha256": hex(&Sha256::digest(b"sqlite-state")), "bytes": 12},
    ]));
    manifest["extra"] = serde_json::Value::String("unsigned".into());
    let (_root, base) = fixture_base("agree-extra-key-ok");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    let dest = base.join("dest");
    for dir in [&backup, &dest] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    std::fs::write(backup.join("state.sqlite"), b"sqlite-state").unwrap();
    std::fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_ok(),
        "extra top-level key must verify: {:?}",
        verified.err()
    );
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], true);
    let (_, restored) = run_restore(&context, &backup, &dest, &key);
    assert!(
        restored.is_ok(),
        "extra top-level key must restore: {:?}",
        restored.err()
    );
    assert_eq!(
        std::fs::read(dest.join("wefton.db")).unwrap(),
        b"sqlite-state"
    );
}

#[test]
fn int_f_storage_39_malformed_agreement_uppercase_hmac() {
    let mut manifest = sign_manifest(serde_json::json!([
        {"name": "state.sqlite", "sha256": hex(&Sha256::digest(b"sqlite-state")), "bytes": 12},
    ]));
    let hmac = manifest["hmac"].as_str().unwrap().to_uppercase();
    manifest["hmac"] = serde_json::Value::String(hmac);
    assert_malformed_both_ways(
        "uppercase-hmac",
        manifest,
        &[("state.sqlite", b"sqlite-state".to_vec())],
        "manifest malformed",
        ErrorCode::IntegrityFailure,
    );
}

#[test]
fn int_f_storage_39_malformed_agreement_stripped_fingerprint() {
    let mut manifest = sign_manifest(serde_json::json!([
        {"name": "state.sqlite", "sha256": hex(&Sha256::digest(b"sqlite-state")), "bytes": 12},
    ]));
    manifest.as_object_mut().unwrap().remove("keyFingerprint");
    assert_malformed_both_ways(
        "stripped-fingerprint",
        manifest,
        &[("state.sqlite", b"sqlite-state".to_vec())],
        "integrity not provable: this backup is not signed with your key",
        ErrorCode::InvalidInput,
    );
}

#[test]
fn int_f_storage_39_stripped_fingerprint_restore_needs_accept_unverified() {
    let (_root, base) = fixture_base("agree-stripped-accepted");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    let dest = base.join("dest");
    for dir in [&backup, &dest] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    std::fs::write(backup.join("state.sqlite"), b"sqlite-state").unwrap();
    let mut manifest = sign_manifest(serde_json::json!([
        {"name": "state.sqlite", "sha256": hex(&Sha256::digest(b"sqlite-state")), "bytes": 12},
    ]));
    manifest.as_object_mut().unwrap().remove("keyFingerprint");
    std::fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let context = context_for(base.join("data"));
    let (_, refused) = run_restore(&context, &backup, &dest, &key);
    let error = refused.expect_err("a stripped manifest must be refused without the flag");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("--accept-unverified"),
        "the refusal must name the flag: {}",
        error.message
    );
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    let (_, accepted) = run_restore_flags(
        &context,
        &backup,
        &dest,
        &key,
        &["--accept-unverified", "--actor", "human:tester"],
    );
    assert!(
        accepted.is_ok(),
        "a stripped manifest must restore with the flag: {:?}",
        accepted.as_ref().err()
    );
}

#[test]
fn int_f_storage_39_malformed_agreement_fingerprint_with_embedded_key() {
    let manifest = sign_manifest(serde_json::json!([
        {"name": "state.sqlite", "sha256": hex(&Sha256::digest(b"sqlite-state")), "bytes": 12},
        {"name": "backup.key", "sha256": hex(&Sha256::digest(KEY)), "bytes": 32},
    ]));
    assert_malformed_both_ways(
        "fingerprint-with-key",
        manifest,
        &[
            ("state.sqlite", b"sqlite-state".to_vec()),
            ("backup.key", KEY.to_vec()),
        ],
        "manifest malformed",
        ErrorCode::IntegrityFailure,
    );
}

#[test]
fn int_f_storage_39_malformed_agreement_entry_extra_key() {
    // Unknown entry keys are ignored, so the entry parses; but this manifest was
    // signed over the unprojected entries, so the signature cannot check out and
    // the tamper is still caught, at the signature instead of the shape.
    let manifest = sign_manifest(serde_json::json!([
        {"name": "state.sqlite", "sha256": hex(&Sha256::digest(b"sqlite-state")), "bytes": 12, "note": "unsigned"},
    ]));
    assert_malformed_both_ways(
        "entry-extra-key",
        manifest,
        &[("state.sqlite", b"sqlite-state".to_vec())],
        "manifest hmac mismatch",
        ErrorCode::IntegrityFailure,
    );
}

#[test]
fn int_f_storage_39_malformed_agreement_entry_missing_field() {
    let manifest = sign_manifest(serde_json::json!([
        {"name": "state.sqlite", "sha256": hex(&Sha256::digest(b"sqlite-state"))},
    ]));
    assert_malformed_both_ways(
        "entry-missing-field",
        manifest,
        &[("state.sqlite", b"sqlite-state".to_vec())],
        "manifest entry 0 malformed",
        ErrorCode::IntegrityFailure,
    );
}
