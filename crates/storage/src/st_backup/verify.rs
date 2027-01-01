use std::path::Path;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use wefton_foundation::core_error::{ErrorCode, WeftonError, error_code_text};
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemBoundary};

use super::{BackupKey, BackupProblem, BackupVerdict, DataDirClassification};

pub(crate) fn verify(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    classification: &dyn DataDirClassification,
    target_dir: &Path,
    key: &BackupKey,
    data_dir: Option<&Path>,
) -> Result<BackupVerdict, WeftonError> {
    let mut verdict = verify_inner(filesystem, target_dir, key)?;
    if let Some(data_dir) = data_dir {
        let names = super::unclassified_entries(filesystem, classification, data_dir)?;
        let unclassified: Vec<String> = names
            .into_iter()
            .map(|name| format!("not backed up and not classified: {name}"))
            .collect();
        match &mut verdict.warnings {
            Some(warnings) => warnings.extend(unclassified),
            None => verdict.warnings = Some(unclassified),
        }
    }
    Ok(verdict)
}

/// Human-facing text for one problem: one line, English then Traditional
/// Chinese. It never carries internal error codes or reason ids; those stay
/// in the machine-readable details (`problem_code`).
pub fn problem_text(problem: &BackupProblem) -> String {
    match problem {
        BackupProblem::Incomplete => {
            "incomplete backup: no manifest.json, so the backup did not finish; make a new backup / 備份不完整：沒有 manifest.json，表示備份未完成；請重新建立備份"
                .to_string()
        }
        BackupProblem::ManifestUnreadable(reason) => {
            format!("manifest unreadable: {reason} / 清單無法讀取：{reason}")
        }
        BackupProblem::BackupUnreadable(reason) => {
            format!("backup unreadable: {reason} / 備份無法讀取：{reason}")
        }
        BackupProblem::ManifestMalformed => {
            "manifest malformed / 清單格式錯誤".to_string()
        }
        BackupProblem::ManifestHmacMismatch => {
            "manifest hmac mismatch / 清單驗證碼不符".to_string()
        }
        BackupProblem::LegacyKeyEmbedded => "integrity not provable: this backup was made by an older version and carries its own key; create a new backup / 完整性無法證明：此備份由舊版建立且內含金鑰，請建立新的備份"
            .to_string(),
        BackupProblem::LegacyUnsigned => "integrity not provable: this backup is not signed with your key; create a new backup / 完整性無法證明：此備份未以你的金鑰簽署，請建立新的備份"
            .to_string(),
        BackupProblem::ManifestEntryMalformed(index) => {
            format!("manifest entry {index} malformed / 清單第 {index} 項格式錯誤")
        }
        BackupProblem::DuplicateEntry(name) => {
            format!("duplicate entry: {name} / 重複項目：{name}")
        }
        BackupProblem::Missing(name) => format!("missing: {name} / 缺少：{name}"),
        BackupProblem::Unreadable { name, .. } => {
            format!("unreadable: {name} / 無法讀取：{name}")
        }
        BackupProblem::Changed(name) => format!("changed: {name} / 已變更：{name}"),
        BackupProblem::MalformedLine { name, line } => {
            format!("malformed: {name} line {line} / 格式錯誤：{name} 第 {line} 行")
        }
        BackupProblem::Unexpected(name) => {
            format!("unexpected: {name} / 未預期的檔案：{name}")
        }
    }
}

/// Machine-readable code for one problem, kept in the JSON details so the
/// human text can stay free of internal codes and reason ids. For an
/// unreadable payload the underlying error code is appended after a colon
/// (for example `unreadable:IO_ERROR`).
pub fn problem_code(problem: &BackupProblem) -> String {
    match problem {
        BackupProblem::Incomplete => "incomplete".to_string(),
        BackupProblem::ManifestUnreadable(_) => "manifest_unreadable".to_string(),
        BackupProblem::BackupUnreadable(_) => "backup_unreadable".to_string(),
        BackupProblem::ManifestMalformed => "manifest_malformed".to_string(),
        BackupProblem::ManifestHmacMismatch => "manifest_hmac_mismatch".to_string(),
        BackupProblem::LegacyKeyEmbedded => "legacy_key_embedded".to_string(),
        BackupProblem::LegacyUnsigned => "legacy_unsigned".to_string(),
        BackupProblem::ManifestEntryMalformed(_) => "manifest_entry_malformed".to_string(),
        BackupProblem::DuplicateEntry(_) => "duplicate_entry".to_string(),
        BackupProblem::Missing(_) => "missing".to_string(),
        BackupProblem::Unreadable { code, .. } => format!("unreadable:{code}"),
        BackupProblem::Changed(_) => "changed".to_string(),
        BackupProblem::MalformedLine { .. } => "malformed_line".to_string(),
        BackupProblem::Unexpected(_) => "unexpected".to_string(),
    }
}

fn single_problem(problem: BackupProblem) -> BackupVerdict {
    BackupVerdict {
        ok: false,
        problems: vec![problem],
        warnings: None,
    }
}

fn verify_inner(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    target_dir: &Path,
    key: &BackupKey,
) -> Result<BackupVerdict, WeftonError> {
    let pin = match filesystem.checked_path(target_dir, false) {
        Ok(pin) => pin,
        Err(error) if error.code == ErrorCode::Unsupported => return Err(error),
        Err(error) => {
            return Ok(single_problem(BackupProblem::BackupUnreadable(
                error.message,
            )));
        }
    };
    let Some(identity) = pin.identity() else {
        let _ = pin.close();
        return Ok(single_problem(BackupProblem::BackupUnreadable(
            "backup target does not exist".to_string(),
        )));
    };
    if identity.kind != EntryKind::Directory {
        let _ = pin.close();
        return Ok(single_problem(BackupProblem::BackupUnreadable(
            "backup target is not a directory".to_string(),
        )));
    }
    let boundary = match filesystem.acquire(&AcquisitionRequest {
        registered_source: target_dir.to_path_buf(),
        authorized_identity: identity,
    }) {
        Ok(boundary) => boundary,
        Err(error) if error.code == ErrorCode::Unsupported => {
            let _ = pin.close();
            return Err(error);
        }
        Err(error) => {
            let _ = pin.close();
            return Ok(single_problem(BackupProblem::BackupUnreadable(
                error.message,
            )));
        }
    };
    let verdict = check_files(boundary.as_ref(), key);
    let _ = boundary.close();
    let _ = pin.close();
    verdict
}

fn check_files(
    boundary: &dyn FilesystemBoundary,
    key: &BackupKey,
) -> Result<BackupVerdict, WeftonError> {
    let mut problems = Vec::new();
    let manifest_bytes = match boundary.read(Path::new("manifest.json")) {
        Ok(bytes) => bytes,
        // The manifest is published last: without it the backup did not finish.
        Err(error) if error.code == ErrorCode::NotFound => {
            return Ok(single_problem(BackupProblem::Incomplete));
        }
        Err(error) => {
            return Ok(single_problem(BackupProblem::ManifestUnreadable(
                error.message,
            )));
        }
    };
    let manifest: serde_json::Value = match serde_json::from_slice(&manifest_bytes) {
        Ok(manifest) => manifest,
        Err(_) => return Ok(single_problem(BackupProblem::ManifestMalformed)),
    };
    let parsed = match super::manifest::parse_manifest(&manifest) {
        super::manifest::ManifestShape::Parsed(parsed) => parsed,
        super::manifest::ManifestShape::TooNew => return Err(super::manifest_too_new()),
        super::manifest::ManifestShape::Malformed => {
            return Ok(single_problem(BackupProblem::ManifestMalformed));
        }
    };
    let (created_at, files, hmac) = (parsed.created_at, parsed.files, parsed.hmac);
    if parsed.legacy {
        if parsed.carries_own_key {
            return Ok(single_problem(BackupProblem::LegacyKeyEmbedded));
        }
        return Ok(single_problem(BackupProblem::LegacyUnsigned));
    }
    let fingerprint = parsed.fingerprint.expect("manifest key fingerprint");
    if !hmac_matches(&super::backup_key_fingerprint(key), fingerprint) {
        return Err(super::fingerprint_mismatch_error());
    }

    let files_value = super::manifest::canonical_files(files);
    let v1 = match (
        parsed.format,
        parsed.wefton_version,
        parsed.store_format,
        parsed.audit_cut,
    ) {
        (Some(_), Some(_), Some(_), Some(audit_cut)) => {
            let object = manifest.as_object().expect("parsed manifest object");
            Some(super::manifest::SignedV1 {
                wefton_version: object.get("weftonVersion").expect("signed wefton version"),
                store_format: object.get("storeFormat").expect("signed store format"),
                audit_cut,
            })
        }
        _ => None,
    };
    if !hmac_matches(
        &manifest_hmac_hex(key, created_at, fingerprint, &files_value, v1),
        hmac,
    ) {
        problems.push(BackupProblem::ManifestHmacMismatch);
    }
    let mut declared = std::collections::BTreeSet::new();
    for (index, entry) in files.iter().enumerate() {
        let Some(entry) = super::manifest::manifest_entry(entry) else {
            problems.push(BackupProblem::ManifestEntryMalformed(index as u64));
            continue;
        };
        let (name, hash, size) = (entry.name, entry.sha256, entry.bytes);
        if !super::snapshot_names::is_snapshot_payload_name(name) {
            problems.push(BackupProblem::ManifestEntryMalformed(index as u64));
            continue;
        }
        if !declared.insert(name.to_owned()) {
            problems.push(BackupProblem::DuplicateEntry(name.to_owned()));
            continue;
        }
        // A checkout can contain arbitrary test input, even a deliberately
        // malformed .jsonl file. Only parse our logs. Hash opaque payloads
        // through the same bounded stream as restore, including databases.
        let path = Path::new(name);
        let cap = size.saturating_add(1);
        let digest = if name.ends_with(".jsonl") && !name.starts_with("worktrees/") {
            boundary
                .read_bounded(path, usize::try_from(cap).unwrap_or(usize::MAX))
                .map(|bytes| {
                    (
                        bytes.len() as u64,
                        wefton_foundation::sha256_hex(&bytes),
                        Some(bytes),
                    )
                })
        } else {
            super::publish::digest_capped(boundary, path, cap)
                .map(|(length, digest)| (length, digest, None))
        };
        match digest {
            Ok((length, digest, log)) => {
                if length != size || digest != hash {
                    problems.push(BackupProblem::Changed(name.to_owned()));
                } else if let Some(bytes) = log {
                    for line in malformed_jsonl_lines(&bytes) {
                        problems.push(BackupProblem::MalformedLine {
                            name: name.to_owned(),
                            line,
                        });
                    }
                }
            }
            Err(error) if error.code == ErrorCode::NotFound => {
                problems.push(BackupProblem::Missing(name.to_owned()));
            }
            Err(error) if error.code == ErrorCode::LimitExceeded => {
                problems.push(BackupProblem::Changed(name.to_owned()));
            }
            Err(error) => problems.push(BackupProblem::Unreadable {
                name: name.to_owned(),
                code: error_code_text(error.code),
            }),
        }
    }
    let mut found = Vec::new();
    collect_files(boundary, "", &mut found)?;
    for name in found {
        if name != "manifest.json" && !declared.contains(&name) {
            problems.push(BackupProblem::Unexpected(name));
        }
    }
    // What the backup left out, in create's own words; backups made before
    // the manifest carried the list say nothing, as before.
    let mut warnings = None;
    let (skipped, skipped_overflow) = super::manifest_skipped(&manifest);
    if let Some(line) = super::describe_skipped(&skipped, skipped_overflow) {
        warnings = Some(vec![line]);
    }
    Ok(BackupVerdict {
        ok: problems.is_empty(),
        problems,
        warnings,
    })
}

fn manifest_hmac_hex(
    key: &BackupKey,
    created_at: &serde_json::Value,
    fingerprint: &str,
    files: &serde_json::Value,
    v1: Option<super::manifest::SignedV1<'_>>,
) -> String {
    let canonical = super::manifest::signed_bytes(created_at, files, fingerprint, v1);
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&key._bytes) else {
        return "0".repeat(63) + "1";
    };
    mac.update(&canonical);
    hex_bytes(&mac.finalize().into_bytes())
}

fn hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn hmac_matches(expected_hex: &str, given: &str) -> bool {
    if expected_hex.len() != given.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected_hex.bytes().zip(given.bytes()) {
        diff |= left ^ right;
    }
    diff == 0
}

fn malformed_jsonl_lines(bytes: &[u8]) -> Vec<u64> {
    let text = String::from_utf8_lossy(bytes);
    let mut bad = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if serde_json::from_str::<serde_json::Value>(line).is_err() {
            bad.push(index as u64 + 1);
        }
    }
    bad
}

fn collect_files(
    boundary: &dyn FilesystemBoundary,
    dir: &str,
    out: &mut Vec<String>,
) -> Result<(), WeftonError> {
    for base in boundary.list(Path::new(dir))? {
        let base = base.to_string_lossy().into_owned();
        let name = if dir.is_empty() {
            base
        } else {
            format!("{dir}/{base}")
        };
        match boundary.stat(Path::new(&name))? {
            Some(identity) if identity.kind == EntryKind::Directory => {
                collect_files(boundary, &name, out)?;
            }
            Some(_) => out.push(name),
            None => {}
        }
    }
    Ok(())
}
