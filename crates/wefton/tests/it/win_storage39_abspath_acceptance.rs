//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

const KEY: [u8; 32] = [7; 32];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sign_entries(entries: &[(&str, Vec<u8>)]) -> serde_json::Value {
    let files: Vec<serde_json::Value> = entries
        .iter()
        .map(|(name, bytes)| {
            serde_json::json!({
                "name": name,
                "sha256": hex(&Sha256::digest(bytes)),
                "bytes": bytes.len(),
            })
        })
        .collect();
    let fingerprint = wefton_storage::st_backup::backup_key_fingerprint(
        &wefton_storage::st_backup::backup_key(&KEY).unwrap(),
    );
    let body = serde_json::json!({"createdAt": "2026-11-18T00:00:00.000Z", "files": files, "keyFingerprint": fingerprint});
    let mut mac = Hmac::<Sha256>::new_from_slice(&KEY).unwrap();
    mac.update(&serde_json::to_vec(&body).unwrap());
    serde_json::json!({
        "createdAt": body["createdAt"],
        "files": files,
        "keyFingerprint": body["keyFingerprint"],
        "hmac": hex(&mac.finalize().into_bytes()),
    })
}

fn is_unsafe_name(name: &str) -> bool {
    use std::path::Path;
    Path::new(name).is_absolute()
        || name.contains("..")
        || name.contains('\\')
        || name.is_empty()
        || name.split('/').any(|part| part.is_empty() || part == ".")
}

#[test]
fn win_storage39_abspath_cli_refuses_malformed_entry() {
    for bad_name in [
        "./state.sqlite",
        "/state.sqlite",
        "audit-segments\\audit-1-2.log",
        "audit-segments/../audit-1-2.log",
        "",
    ] {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("wefton acc 39 abspath 備份");
        std::fs::create_dir(&base).unwrap();
        println!("acceptance base: {}", base.display());
        let backup = base.join("backup");
        std::fs::create_dir(&backup).unwrap();
        let key = base.join("backup.key");
        std::fs::write(&key, KEY).unwrap();
        std::fs::write(backup.join("state.sqlite"), b"sqlite-state").unwrap();
        if !is_unsafe_name(bad_name) {
            let path = backup.join(bad_name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&path, b"payload").unwrap();
        }
        let manifest = sign_entries(&[
            ("state.sqlite", b"sqlite-state".to_vec()),
            (bad_name, b"payload".to_vec()),
        ]);
        std::fs::write(
            backup.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(backup.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(stored["files"][1]["name"], bad_name);

        let h = harness::Prod::new();
        let backup_arg = backup.display().to_string();
        let key_arg = key.display().to_string();
        let out = h.run_cli(&["backup", "verify", &backup_arg, "--key-file", &key_arg]);
        assert!(!out.status.success(), "{bad_name} must be refused");
        let verdict: serde_json::Value = serde_json::from_str(&out.stdout_str()).unwrap();
        assert_eq!(verdict["ok"], false);
        let problems = verdict["problems"].as_array().unwrap();
        assert!(
            problems.iter().any(|problem| problem
                .as_str()
                .is_some_and(|text| text.starts_with("manifest entry 1 malformed"))),
            "{bad_name} must report manifest entry 1 malformed, got {}",
            out.stdout_str()
        );
        assert!(
            problems.iter().all(|problem| !problem
                .as_str()
                .is_some_and(|text| text.contains("manifest hmac mismatch"))),
            "{bad_name} must not report hmac mismatch, got {}",
            out.stdout_str()
        );
        assert_eq!(
            std::fs::read(backup.join("state.sqlite")).unwrap(),
            b"sqlite-state",
            "{bad_name} must not overwrite backup/state.sqlite"
        );
    }
}
