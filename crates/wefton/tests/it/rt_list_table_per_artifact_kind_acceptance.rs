//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use base64::Engine as _;
use sha2::{Digest, Sha512};
use wefton_artifacts::native_release::table_adapter_from_text;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn stored_zip(entries: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut offsets = Vec::new();
    for &(name, data) in entries {
        offsets.push(out.len() as u32);
        let crc = crc32(data);
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        let attrs = (0o100755u32) << 16;
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&0x031Eu16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&attrs.to_le_bytes());
        central.extend_from_slice(&offsets[offsets.len() - 1].to_le_bytes());
        central.extend_from_slice(name);
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    let cd_size = (out.len() as u32) - cd_offset;
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn sri_of(bytes: &[u8]) -> String {
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}

fn row_text(kind: &str, entry: &str, bytes: &[u8], sri: &str) -> String {
    serde_json::json!([{
        "runtime_id": "rt.zip",
        "channel": "stable",
        "version": "1",
        "source_kind": "https_archive",
        "artifacts": [{
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "url": "https://example.com/rt.zip",
            "sri": sri,
            "triple": format!("{}-{}-wefton-test", std::env::consts::ARCH, std::env::consts::OS),
            "windows": false,
            "max_bytes": bytes.len() as u64,
            "entry": entry,
            "kind": kind,
        }],
    }])
    .to_string()
}

fn stage_of(harness: &harness::Prod, name: &str) -> std::path::PathBuf {
    let stage = harness.data_dir().join(name);
    std::fs::create_dir_all(&stage).unwrap();
    stage
}

#[test]
fn zip_kind_over_archive_row_extracts_entry_that_runs() {
    let harness = harness::Prod::new();
    let stage = stage_of(&harness, "zip-good");
    let script: &[u8] = b"#!/bin/sh\necho fixture-cli 1.10.0\n";
    let bytes = stored_zip(&[(b"tool", script)]);
    let adapter =
        table_adapter_from_text(&row_text("zip", "tool", &bytes, &sri_of(&bytes)), "rt.zip")
            .unwrap();
    let path = stage.join("download");
    std::fs::write(&path, &bytes).unwrap();
    let staged = adapter
        .extract(&stage, std::slice::from_ref(&path))
        .unwrap();
    let expected = std::fs::canonicalize(&stage)
        .unwrap()
        .join("zip-extracted")
        .join("tool");
    assert_eq!(staged.executable, expected);
    assert_eq!(std::fs::read(&staged.executable).unwrap(), script);
    let out = wefton_testkit::command_from(&staged.executable)
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success(), "fixture entry runs: {out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("fixture-cli 1.10.0"),
        "fixture version on stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn zip_traversal_entry_refused_with_stable_reason_and_nothing_left() {
    let harness = harness::Prod::new();
    let stage = stage_of(&harness, "zip-traversal");
    let bytes = stored_zip(&[(b"../evil", b"bin")]);
    let adapter =
        table_adapter_from_text(&row_text("zip", "evil", &bytes, &sri_of(&bytes)), "rt.zip")
            .unwrap();
    let path = stage.join("download");
    std::fs::write(&path, &bytes).unwrap();
    let error = adapter
        .extract(&stage, std::slice::from_ref(&path))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("native_archive_unsafe_path".into()))
    );
    assert_eq!(
        error.message,
        "The archive holds an entry whose path escapes the staging folder."
    );
    assert!(!stage.join("zip-extracted").exists());
    assert!(!harness.data_dir().join("evil").exists());
}

#[test]
fn binary_kind_over_archive_row_places_entry_and_checks_sri() {
    let harness = harness::Prod::new();
    let stage = stage_of(&harness, "binary-good");
    let bytes: &[u8] = b"raw-tool-bytes";
    let adapter = table_adapter_from_text(
        &row_text("https_binary", "tool", bytes, &sri_of(bytes)),
        "rt.zip",
    )
    .unwrap();
    let path = stage.join("download");
    std::fs::write(&path, bytes).unwrap();
    let staged = adapter
        .extract(&stage, std::slice::from_ref(&path))
        .unwrap();
    assert_eq!(
        staged.executable,
        std::fs::canonicalize(&stage).unwrap().join("tool")
    );
    assert_eq!(std::fs::read(&staged.executable).unwrap(), bytes);
    let stage = stage_of(&harness, "binary-bad-sri");
    let wrong = sri_of(b"other-bytes");
    let adapter =
        table_adapter_from_text(&row_text("https_binary", "tool", bytes, &wrong), "rt.zip")
            .unwrap();
    let path = stage.join("download");
    std::fs::write(&path, bytes).unwrap();
    let error = adapter
        .extract(&stage, std::slice::from_ref(&path))
        .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("integrity_failed".into()))
    );
    assert!(!stage.join("tool").exists());
}

#[test]
fn embedded_reviewed_rows_with_per_artifact_kinds_parse() {
    let text = include_str!("../../../artifacts/data/reviewed_releases.json");
    for id in ["pi.pi", "google.agy"] {
        assert!(
            table_adapter_from_text(text, id).is_ok(),
            "embedded row parses: {id}"
        );
    }
}
