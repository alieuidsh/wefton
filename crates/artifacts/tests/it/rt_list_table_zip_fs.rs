//! ACCEPTANCE: zip refusal and fixture execution via the public table adapter (integration; std::fs/process allowed outside src scan).
use base64::Engine as _;
use sha2::{Digest, Sha512};
use wefton_artifacts::native_release::{AcquisitionAdapter, table_adapter_from_text};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn fixture_stage() -> wefton_testkit::TempDir {
    wefton_testkit::TempDir::new("wefton-rtlist-zip")
}

struct TestZipEntry {
    name: Vec<u8>,
    data: Vec<u8>,
    method: u16,
    mode: u32,
    symlink: bool,
    utf8: bool,
    uncompressed_len: u32,
    crc: u32,
}

impl TestZipEntry {
    fn stored(name: &[u8], data: &[u8], mode: u32) -> Self {
        Self {
            name: name.to_vec(),
            data: data.to_vec(),
            method: 0,
            mode,
            symlink: false,
            utf8: true,
            uncompressed_len: data.len() as u32,
            crc: crc32(data),
        }
    }
}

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

fn test_zip_bytes(entries: &[TestZipEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut offsets = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        offsets.push(out.len() as u32);
        let flags: u16 = if entry.utf8 { 0x0800 } else { 0 };
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&entry.method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&entry.crc.to_le_bytes());
        out.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&entry.uncompressed_len.to_le_bytes());
        out.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&entry.name);
        out.extend_from_slice(&entry.data);
        let file_type = if entry.symlink { 0o120000 } else { 0o100000 };
        let attrs = (file_type | (entry.mode & 0o7777)) << 16;
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&0x031Eu16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&entry.method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&entry.crc.to_le_bytes());
        central.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        central.extend_from_slice(&entry.uncompressed_len.to_le_bytes());
        central.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&attrs.to_le_bytes());
        central.extend_from_slice(&offsets[index].to_le_bytes());
        central.extend_from_slice(&entry.name);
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

fn refusal_en(reason: &str) -> &str {
    match reason {
        "native_archive_unsafe_path" => {
            "The archive holds an entry whose path escapes the staging folder."
        }
        "native_archive_link" => "The archive holds a link entry; links are not extracted.",
        "native_archive_too_large" => "An archive entry exceeds the extraction size limit.",
        "native_archive_too_many" => {
            "The archive holds more entries than the extraction limit allows."
        }
        "native_archive_entry_missing" => "The expected entry is missing from the archive.",
        _ => "The archive entry is not a supported regular file.",
    }
}

fn zip_member(name: &[u8], data: &[u8]) -> TestZipEntry {
    TestZipEntry::stored(name, data, 0o644)
}

fn sri_of(bytes: &[u8]) -> String {
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}

fn zip_row(entry: &str, bytes: &[u8]) -> String {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    serde_json::json!([{
        "runtime_id": "rt.zip",
        "channel": "stable",
        "version": "1",
        "source_kind": "https_archive",
        "artifacts": [{
            "os": os,
            "arch": arch,
            "url": "https://example.com/rt.zip",
            "sri": sri_of(bytes),
            "triple": format!("{arch}-{os}-wefton-test"),
            "windows": os == "windows",
            "max_bytes": bytes.len() as u64,
            "entry": entry,
            "kind": "zip",
        }],
    }])
    .to_string()
}

fn zip_adapter(entry: &str, bytes: &[u8]) -> std::sync::Arc<dyn AcquisitionAdapter> {
    table_adapter_from_text(&zip_row(entry, bytes), "rt.zip").unwrap()
}

fn assert_zip_refused(entry: &str, bytes: &[u8], reason: &str, code: ErrorCode) {
    let adapter = zip_adapter(entry, bytes);
    let dir = fixture_stage();
    let path = dir.join("download");
    std::fs::write(&path, bytes).unwrap();
    let error = adapter
        .extract(&dir, std::slice::from_ref(&path))
        .unwrap_err();
    assert_eq!(error.code, code, "code for {reason}");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(reason.into())),
        "reason for {reason}"
    );
    assert_eq!(error.message, refusal_en(reason));
    assert!(
        !dir.join("zip-extracted").exists(),
        "nothing left on disk for {reason}"
    );
}

fn assert_zip_placement(
    adapter: &dyn AcquisitionAdapter,
    bytes: &[u8],
    entry: &str,
    expected: &[u8],
) {
    let dir = fixture_stage();
    let path = dir.join("download");
    std::fs::write(&path, bytes).unwrap();
    let staged = adapter.extract(&dir, std::slice::from_ref(&path)).unwrap();
    let expected_path = std::fs::canonicalize(&dir)
        .unwrap()
        .join("zip-extracted")
        .join(entry);
    assert_eq!(staged.executable, expected_path);
    assert_eq!(std::fs::read(&staged.executable).unwrap(), expected);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&staged.executable)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}

#[test]
fn zip_unsafe_names_symlink_and_missing_entry_refused_without_landing() {
    assert_zip_refused(
        "escape",
        &test_zip_bytes(&[zip_member(b"../escape", b"x")]),
        "native_archive_unsafe_path",
        ErrorCode::InvalidInput,
    );
    assert_zip_refused(
        "abs/entry",
        &test_zip_bytes(&[zip_member(b"/abs/entry", b"x")]),
        "native_archive_unsafe_path",
        ErrorCode::InvalidInput,
    );
    let mut raw = zip_member(&[0xff, 0xfe], b"x");
    raw.utf8 = false;
    assert_zip_refused(
        "x",
        &test_zip_bytes(&[raw]),
        "native_archive_unsafe_path",
        ErrorCode::InvalidInput,
    );
    let mut link = zip_member(b"link", b"elsewhere");
    link.symlink = true;
    assert_zip_refused(
        "link",
        &test_zip_bytes(&[link]),
        "native_archive_link",
        ErrorCode::InvalidInput,
    );
    let mut unknown_method = zip_member(b"blob", b"x");
    unknown_method.method = 99;
    assert_zip_refused(
        "blob",
        &test_zip_bytes(&[unknown_method]),
        "native_archive_unsupported",
        ErrorCode::Unsupported,
    );
    assert_zip_refused(
        "wanted",
        &test_zip_bytes(&[zip_member(b"other", b"x")]),
        "native_archive_entry_missing",
        ErrorCode::NotFound,
    );
}

#[test]
fn zip_entry_count_cap_holds_at_and_over_the_limit() {
    let over: Vec<TestZipEntry> = (0..4097)
        .map(|n| zip_member(format!("f{n:04}").as_bytes(), b"x"))
        .collect();
    assert_zip_refused(
        "f0000",
        &test_zip_bytes(&over),
        "native_archive_too_many",
        ErrorCode::LimitExceeded,
    );
    let mut at: Vec<TestZipEntry> = (0..4095)
        .map(|n| zip_member(format!("f{n:04}").as_bytes(), b"x"))
        .collect();
    let mut wanted = zip_member(b"f4095", b"payload");
    wanted.mode = 0o755;
    at.push(wanted);
    let bytes = test_zip_bytes(&at);
    let adapter = zip_adapter("f4095", &bytes);
    assert_zip_placement(adapter.as_ref(), &bytes, "f4095", b"payload");
}

#[cfg(unix)]
fn fixture_script() -> (&'static str, Vec<u8>) {
    (
        "fixture-entry",
        b"#!/bin/sh\nprintf 'fixture-cli 1.10.0\\n'\n".to_vec(),
    )
}

#[cfg(windows)]
fn fixture_script() -> (&'static str, Vec<u8>) {
    (
        "fixture-entry.bat",
        b"@echo off\r\necho fixture-cli 1.10.0\r\n".to_vec(),
    )
}

#[test]
fn zip_good_entry_runs_fixture_version_on_host() {
    use std::io::Write as _;
    let (name, script) = fixture_script();
    let mut deflate =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    deflate.write_all(&script).unwrap();
    let compressed = deflate.finish().unwrap();
    let members = vec![TestZipEntry {
        name: name.as_bytes().to_vec(),
        data: compressed,
        method: 8,
        mode: 0o755,
        symlink: false,
        utf8: true,
        uncompressed_len: script.len() as u32,
        crc: crc32(&script),
    }];
    let bytes = test_zip_bytes(&members);
    let adapter = zip_adapter(name, &bytes);
    let dir = fixture_stage();
    let path = dir.join("download");
    std::fs::write(&path, &bytes).unwrap();
    let staged = adapter.extract(&dir, std::slice::from_ref(&path)).unwrap();
    #[cfg(unix)]
    let output = std::process::Command::new(&staged.executable)
        .arg("--version")
        .output()
        .unwrap();
    #[cfg(windows)]
    let output = {
        let mut command = std::process::Command::new("cmd");
        command
            .current_dir(staged.executable.parent().unwrap())
            .arg("/c")
            .arg(name)
            .arg("--version")
            .output()
            .unwrap()
    };
    assert!(
        output.status.success(),
        "status={:?} stdout={:?} stderr={:?}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("fixture-cli 1.10.0"), "{stdout:?}");
}
