#[derive(Clone, PartialEq, Eq)]
pub struct BackupKey {
    _bytes: Vec<u8>,
}

impl std::fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupKey")
            .field("_bytes", &format_args!("<redacted>"))
            .finish()
    }
}

pub fn backup_key(
    bytes: &[u8],
) -> Result<crate::st_backup::BackupKey, wefton_foundation::core_error::WeftonError> {
    if bytes.len() < 32 {
        return Err(invalid_key("backup key must contain at least 32 bytes"));
    }
    Ok(BackupKey {
        _bytes: bytes.to_vec(),
    })
}

#[derive(Clone, PartialEq, Eq)]
pub struct RestoreSecretKey {
    _bytes: Vec<u8>,
}

impl std::fmt::Debug for RestoreSecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestoreSecretKey")
            .field("_bytes", &format_args!("<redacted>"))
            .finish()
    }
}

pub fn restore_secret_key(
    bytes: &[u8],
) -> Result<crate::st_backup::RestoreSecretKey, wefton_foundation::core_error::WeftonError> {
    if bytes.len() != 32 {
        return Err(invalid_key("secret key must contain exactly 32 bytes"));
    }
    Ok(RestoreSecretKey {
        _bytes: bytes.to_vec(),
    })
}

fn invalid_key(message: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: message.to_owned(),
        details: Default::default(),
    }
}

pub fn min_key_bytes() -> usize {
    32
}

/// Fingerprint recorded in the backup manifest in place of the integrity key
/// itself. The key never goes into the backup; only this fingerprint does, so
/// a stolen backup cannot be re-signed with a key taken from inside it. It is
/// a MAC of a fixed label, not a plain hash of the key: for a key longer than
/// the hash block, HMAC itself keys on the plain hash of the key, so a plain
/// hash in the manifest would let anyone re-sign it.
pub fn backup_key_fingerprint(key: &BackupKey) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac =
        Hmac::<sha2::Sha256>::new_from_slice(&key._bytes).expect("HMAC accepts keys of any length");
    mac.update(b"wefton backup key fingerprint v1");
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) fn constant_time_hex_equal(expected: &str, given: &str) -> bool {
    if expected.len() != given.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.bytes().zip(given.bytes()) {
        diff |= left ^ right;
    }
    diff == 0
}

pub(super) fn fingerprint_mismatch_error() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: "backup key does not match this backup: key fingerprint mismatch / 備份金鑰與此備份不符：金鑰指紋不符"
            .into(),
        details: [(
            "problemCodes".to_string(),
            wefton_foundation::core_error::JsonValue::Array(vec![
                wefton_foundation::core_error::JsonValue::String("key_mismatch".to_string()),
            ]),
        )]
        .into(),
    }
}

pub(super) fn legacy_restore_refusal(
    carries_own_key: bool,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    let message = if carries_own_key {
        "backup restore refused: this backup was made by an older version and carries its own key; pass --accept-unverified --actor human:<name> to restore unverified content / 備份還原已拒絕：此備份由舊版建立且內含金鑰，請以 --accept-unverified --actor human:<name> 還原未驗證內容"
    } else {
        "backup restore refused: this backup is not signed with your key; pass --accept-unverified --actor human:<name> to restore unverified content / 備份還原已拒絕：此備份未以你的金鑰簽署，請以 --accept-unverified --actor human:<name> 還原未驗證內容"
    };
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: Default::default(),
    }
}

pub fn secret_key_bytes() -> usize {
    32
}

pub fn read_key_file(
    _file: &std::path::Path,
) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
    key_files::read(_file)
}

pub fn backup_keygen(
    _key_file: &std::path::Path,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    key_files::generate(_key_file)
}

#[path = "st_backup/key_files.rs"]
mod key_files;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataDirEntryKind {
    File,
    Dir,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreEntry {
    pub name: String,
    pub kind: crate::st_backup::DataDirEntryKind,
}

pub trait DataDirClassification {
    fn restore_entries(&self) -> Vec<crate::st_backup::RestoreEntry>;
    fn is_transient_name(&self, _name: &str) -> bool;
    fn backup_name_allowed(&self, _name: &str) -> bool;
    fn unclassified_names(&self, _names: &[String]) -> Vec<String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupFileEntry {
    pub name: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSkipped {
    pub name: String,
    /// `secret`, `cache`, `yours`, `legacy`, `local` or `unreadable`.
    pub reason: &'static str,
}

/// The one line about what stayed behind, shared by create, verify and
/// restore so all three say the same: caches and secrets are rebuilt or
/// signed in again on restore; the person's own files were never ours to
/// take; the rest was left out.
pub fn describe_skipped(skipped: &[BackupSkipped], skipped_overflow: usize) -> Option<String> {
    if skipped.is_empty() && skipped_overflow == 0 {
        return None;
    }
    let mut rebuilt = Vec::new();
    let mut yours = Vec::new();
    let mut left_out = Vec::new();
    for skip in skipped {
        match skip.reason {
            "secret" | "cache" => rebuilt.push(skip.name.as_str()),
            "yours" => yours.push(skip.name.as_str()),
            _ => left_out.push(skip.name.as_str()),
        }
    }
    let mut parts = Vec::new();
    if !rebuilt.is_empty() {
        parts.push(format!(
            "{} (rebuilt or signed in again on restore)",
            rebuilt.join(", ")
        ));
    }
    if !yours.is_empty() {
        parts.push(format!("{} (your files, left out)", yours.join(", ")));
    }
    if !left_out.is_empty() {
        parts.push(format!("{} (left out)", left_out.join(", ")));
    }
    if skipped_overflow > 0 {
        parts.push(format!("and {skipped_overflow} more"));
    }
    Some(format!("not in this backup: {}", parts.join("; ")))
}

/// The skipped list as the manifest carries it (unsigned): entries with a
/// string name and reason, defensively read so a malformed list never breaks
/// verify or restore.
pub fn manifest_skipped(manifest: &serde_json::Value) -> (Vec<BackupSkipped>, usize) {
    let skipped: Vec<BackupSkipped> = manifest
        .get("skipped")
        .and_then(|skipped| skipped.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    let name = entry.get("name")?.as_str()?.to_owned();
                    let reason = entry.get("reason")?.as_str()?;
                    let reason: &'static str = match reason {
                        "secret" => "secret",
                        "cache" => "cache",
                        "yours" => "yours",
                        "legacy" => "legacy",
                        "local" => "local",
                        "unreadable" => "unreadable",
                        _ => return None,
                    };
                    Some(BackupSkipped { name, reason })
                })
                .collect()
        })
        .unwrap_or_default();
    let overflow = manifest
        .get("skippedOverflow")
        .and_then(|overflow| overflow.as_u64())
        .map(|overflow| overflow as usize)
        .unwrap_or(0);
    (skipped, overflow)
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackupManifest {
    pub created_at: String,
    pub files: Vec<crate::st_backup::BackupFileEntry>,
    pub hmac: String,
    pub key_fingerprint: String,
    pub audit_cut: Option<wefton_foundation::core_error::JsonValue>,
    pub format: u64,
    pub wefton_version: String,
    pub store_format: u64,
    pub skipped: Vec<crate::st_backup::BackupSkipped>,
    pub skipped_overflow: usize,
}

/// The restored audit tail must be the backed-up moment. A chain neither side could
/// prove stays unchecked: its bytes are still hash-verified file by file.
fn check_audit_cut(
    data_dir: &std::path::Path,
    cut: &serde_json::Value,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use std::time::Duration;
    let want = (
        cut.get("seq").and_then(|seq| seq.as_u64()),
        cut.get("hash").and_then(|hash| hash.as_str()),
        cut.get("verified").and_then(|verified| verified.as_bool()),
        cut.get("bytes").and_then(|bytes| bytes.as_u64()),
    );
    let (Some(seq), Some(hash), Some(true), bytes) = want else {
        return Ok(());
    };
    let log = crate::st_audit_log::open_audit_log(crate::st_audit_log::AuditLogOptions {
        file: data_dir.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes: crate::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    let (found_seq, found_hash, found_bytes, verified) = crate::st_audit_log::tail_cut(&log)?;
    // The tail and, when the cut names it, the length: trailing bytes after the
    // moment would otherwise slip past the chain check.
    let drifted =
        found_seq != seq || found_hash != hash || bytes.is_some_and(|bytes| found_bytes != bytes);
    if verified && drifted {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            message:
                "backup audit cut mismatch: the restored audit log is not the backed-up moment"
                    .into(),
            details: Default::default(),
        });
    }
    Ok(())
}

pub(super) fn manifest_too_new() -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    WeftonError {
        code: ErrorCode::IoError,
        message: "This backup was made by a newer wefton and cannot be used here; update wefton to use it. / 此備份由較新的 wefton 建立，無法在此使用；請更新 wefton 後再使用。"
            .into(),
        details: [(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("manifest_too_new".to_string()),
        )]
        .into(),
    }
}

pub fn create_backup(
    _filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    _classification: &dyn crate::st_backup::DataDirClassification,
    _data_dir: &std::path::Path,
    _target_dir: &std::path::Path,
    _key: &crate::st_backup::BackupKey,
) -> Result<crate::st_backup::BackupManifest, wefton_foundation::core_error::WeftonError> {
    create_backup_with_space_check(
        _filesystem,
        _classification,
        _data_dir,
        _target_dir,
        _key,
        &mut |path, needed| default_space_check(_filesystem, path, needed),
    )
}

pub type SpaceCheck<'a> =
    dyn FnMut(&std::path::Path, u64) -> Result<(), wefton_foundation::core_error::WeftonError> + 'a;

pub fn create_backup_with_space_check(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    classification: &dyn DataDirClassification,
    data_dir: &std::path::Path,
    target_dir: &std::path::Path,
    key: &BackupKey,
    check_space: &mut SpaceCheck<'_>,
) -> Result<BackupManifest, wefton_foundation::core_error::WeftonError> {
    create_snapshot::create(
        filesystem,
        classification,
        data_dir,
        target_dir,
        key,
        check_space,
    )
}

fn default_space_check(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    path: &std::path::Path,
    needed: u64,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let (total, free) = filesystem.disk_space(path)?;
    if total == 0 || free > total {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "backup volume space unavailable / 無法讀取備份磁碟空間".into(),
            details: Default::default(),
        });
    }
    let after = free.saturating_sub(needed);
    if needed > free
        || (total > 0 && after < 5 * 1_073_741_824 && (after as f64) < total as f64 * 0.03)
    {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
            message: format!(
                "backup refused: needed {needed} bytes, free {free} bytes / 備份已拒絕：需要 {needed} 位元組，可用 {free} 位元組"
            ),
            details: Default::default(),
        });
    }
    Ok(())
}

#[path = "st_backup/publish.rs"]
mod publish;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_cut_matches_empty_and_mismatches_tampered() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let genesis = crate::st_audit_log::genesis_hash();
        // Nothing there: the genesis cut passes.
        let cut = serde_json::json!({"seq": 0, "hash": genesis, "verified": true});
        check_audit_cut(dir, &cut).unwrap();
        // A cut that claims history the files do not have: refused.
        let cut = serde_json::json!({"seq": 5, "hash": genesis, "verified": true});
        let mismatch = check_audit_cut(dir, &cut).unwrap_err();
        assert!(mismatch.message.contains("audit cut mismatch"));
        // Unproven on the backup side: unchecked, not refused.
        let cut = serde_json::json!({"seq": 5, "hash": genesis, "verified": false});
        check_audit_cut(dir, &cut).unwrap();
        // Garbage in the active file: the recompute cannot prove either, unchecked.
        std::fs::write(dir.join("audit.log"), b"not a chain\n").unwrap();
        check_audit_cut(dir, &cut).unwrap();
        let cut = serde_json::json!({"seq": 0, "hash": genesis, "verified": true});
        check_audit_cut(dir, &cut).unwrap();
    }
}

#[path = "st_backup/create_snapshot.rs"]
mod create_snapshot;

#[path = "st_backup/snapshot_names.rs"]
mod snapshot_names;

#[path = "st_backup/manifest.rs"]
mod manifest;

#[path = "st_backup/verify.rs"]
mod verify;

pub use verify::problem_code as verify_problem_code;
pub use verify::problem_text as verify_problem_text;

pub fn unclassified_entries(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    classification: &dyn crate::st_backup::DataDirClassification,
    data_dir: &std::path::Path,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind};

    let pin = filesystem.checked_path(data_dir, false)?;
    let identity = pin.identity().ok_or_else(|| WeftonError {
        code: ErrorCode::NotFound,
        message: "backup data directory does not exist".to_owned(),
        details: Default::default(),
    })?;
    if identity.kind != EntryKind::Directory {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "backup data path is not a directory".to_owned(),
            details: Default::default(),
        });
    }
    let boundary = filesystem.acquire(&AcquisitionRequest {
        registered_source: data_dir.to_path_buf(),
        authorized_identity: identity,
    })?;
    let mut names = Vec::new();
    for entry in boundary.list(std::path::Path::new(""))? {
        let name = entry.to_str().ok_or_else(|| WeftonError {
            code: ErrorCode::InvalidInput,
            message: "backup data directory contains a non-UTF-8 name".to_owned(),
            details: Default::default(),
        })?;
        if !classification.is_transient_name(name) {
            names.push(name.to_owned());
        }
    }
    pin.check()?;
    let unclassified = classification.unclassified_names(&names);
    boundary.close()?;
    pin.close()?;
    Ok(unclassified)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupProblem {
    Incomplete,
    ManifestUnreadable(String),
    BackupUnreadable(String),
    ManifestMalformed,
    ManifestHmacMismatch,
    LegacyKeyEmbedded,
    LegacyUnsigned,
    ManifestEntryMalformed(u64),
    DuplicateEntry(String),
    Missing(String),
    Unreadable { name: String, code: String },
    Changed(String),
    MalformedLine { name: String, line: u64 },
    Unexpected(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupVerdict {
    pub ok: bool,
    pub problems: Vec<crate::st_backup::BackupProblem>,
    pub warnings: Option<Vec<String>>,
}

pub fn verify_backup(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    classification: &dyn crate::st_backup::DataDirClassification,
    target_dir: &std::path::Path,
    key: &crate::st_backup::BackupKey,
    data_dir: Option<&std::path::Path>,
) -> Result<crate::st_backup::BackupVerdict, wefton_foundation::core_error::WeftonError> {
    verify::verify(filesystem, classification, target_dir, key, data_dir)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreRequest {
    pub backup_dir: std::path::PathBuf,
    pub data_dir: std::path::PathBuf,
    pub force: bool,
    pub accept_unverified: bool,
    pub key: crate::st_backup::BackupKey,
    pub secret_key: Option<crate::st_backup::RestoreSecretKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreResult {
    pub restored: Vec<String>,
    /// True when the backup predates signed manifests and was restored
    /// under `--accept-unverified`: content no key vouches for. The
    /// caller records who accepted it.
    pub unverified: bool,
    /// False when every file was restored and synced but the
    /// restore-incomplete marker could not be removed; the caller warns
    /// the user to remove it by hand instead of failing the restore.
    pub marker_removed: bool,
    /// What the backup left out, as its manifest recorded it, so restore
    /// says the same about it as create did. Empty for backups made before
    /// the manifest carried the list.
    pub skipped: Vec<BackupSkipped>,
    pub skipped_overflow: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupRefusalReason {
    TargetNotEmpty,
    NameNotAllowed,
    AuditComponentsNotInBackup,
    BoundaryUnsupported,
}

fn rollback_paths(
    target: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    temps: std::collections::HashSet<String>,
    finals: Vec<String>,
    dirs: Vec<(String, wefton_state_ports::filesystem::EntryIdentity)>,
    mut error: wefton_foundation::core_error::WeftonError,
) -> wefton_foundation::core_error::WeftonError {
    // Best effort, files first and folders deepest first; staging is
    // sequential, so at most one temporary is ever named. A file that is
    // already gone is skipped: its write never reached the disk. A file
    // that is still there is re-acquired through its fresh identity and
    // removed one at a time, so the rollback itself stays flat in files.
    // A folder is removed only when its identity still matches what we
    // created.
    use std::path::Path;
    use wefton_state_ports::filesystem::EntryKind;
    for name in temps.into_iter().chain(finals.into_iter().rev()) {
        let identity = match target.stat(Path::new(&name)) {
            Ok(Some(identity)) => identity,
            Ok(None) => continue,
            Err(cleanup) => {
                error.message.push_str(&format!(
                    ". Backup operation cleanup failed: {name}: {}",
                    cleanup.message
                ));
                continue;
            }
        };
        let removed = match identity.kind {
            EntryKind::File => target
                .acquire_owned(Path::new(&name), &identity, "backup-rollback")
                .and_then(|entry| entry.remove()),
            // Our staged files are never folders; something replaced one.
            EntryKind::Directory => Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "changed during rollback".to_owned(),
                details: Default::default(),
            }),
        };
        if let Err(cleanup) = removed {
            error.message.push_str(&format!(
                ". Backup operation cleanup failed: {name}: {}",
                cleanup.message
            ));
        }
    }
    let mut deep_first = dirs;
    deep_first.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    for (name, identity) in deep_first {
        match target.remove_tree_expect(Path::new(&name), &identity) {
            Ok(true) => {}
            Ok(false) => {
                error.message.push_str(&format!(
                    ". Backup operation cleanup failed: {name}: changed during rollback"
                ));
            }
            Err(cleanup) => {
                error.message.push_str(&format!(
                    ". Backup operation cleanup failed: {name}: {}",
                    cleanup.message
                ));
            }
        }
    }
    error
}

fn project_snapshot_id(name: &str) -> Option<&str> {
    let id = name.strip_prefix("project-")?.strip_suffix(".sqlite")?;
    wefton_foundation::core_ids::validate_id(id).ok()?;
    Some(id)
}

pub fn restore_backup(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    request: &crate::st_backup::RestoreRequest,
) -> Result<crate::st_backup::RestoreResult, wefton_foundation::core_error::WeftonError> {
    restore_backup_with_space_check(filesystem, request, &mut |path, needed| {
        default_space_check(filesystem, path, needed)
    })
}

pub fn restore_backup_with_space_check(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    request: &RestoreRequest,
    check_space: &mut SpaceCheck<'_>,
) -> Result<RestoreResult, wefton_foundation::core_error::WeftonError> {
    use sha2::Sha256;
    use std::path::{Path, PathBuf};
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    use wefton_state_ports::filesystem::AcquisitionRequest;
    let error = |code, message: &str| WeftonError {
        code,
        message: message.into(),
        details: Default::default(),
    };
    let boundary = |path: &std::path::Path| {
        let pin = filesystem.checked_path(path, false)?;
        let identity = pin
            .identity()
            .ok_or_else(|| error(ErrorCode::IoError, "directory missing"))?;
        filesystem.acquire(&AcquisitionRequest {
            registered_source: path.to_path_buf(),
            authorized_identity: identity,
        })
    };
    let source = boundary(&request.backup_dir)?;
    let target = boundary(&request.data_dir)?;
    if !target.list(std::path::Path::new(""))?.is_empty() {
        return Err(error(
            ErrorCode::Conflict,
            "target data directory is not empty",
        ));
    }
    // Files restored below the snapshot would become unexpected payloads
    // in the very next verification of the original backup.
    if filesystem
        .real_path(&request.data_dir)?
        .starts_with(filesystem.real_path(&request.backup_dir)?)
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "restore to a folder outside the backup folder / 請還原至備份資料夾以外的資料夾",
        ));
    }
    source.validate_for_launch()?;
    target.validate_for_launch()?;
    let manifest = source
        .read(std::path::Path::new("manifest.json"))
        .map_err(|failure| {
            if failure.code == ErrorCode::NotFound {
                incomplete_backup(&request.backup_dir)
            } else {
                failure
            }
        })?;
    use hmac::{Hmac, KeyInit, Mac};
    let value: serde_json::Value = serde_json::from_slice(&manifest)
        .map_err(|_| error(ErrorCode::IntegrityFailure, "invalid manifest"))?;
    let parsed = match manifest::parse_manifest(&value) {
        manifest::ManifestShape::Parsed(parsed) => parsed,
        manifest::ManifestShape::TooNew => return Err(manifest_too_new()),
        manifest::ManifestShape::Malformed => {
            return Err(error(ErrorCode::IntegrityFailure, "invalid manifest"));
        }
    };
    let entries = parsed.files;
    if parsed.legacy {
        if !request.accept_unverified {
            return Err(legacy_restore_refusal(parsed.carries_own_key));
        }
    } else {
        let fingerprint = parsed.fingerprint.expect("manifest key fingerprint");
        if !constant_time_hex_equal(&backup_key_fingerprint(&request.key), fingerprint) {
            return Err(fingerprint_mismatch_error());
        }
        let decoded = (0..parsed.hmac.len())
            .step_by(2)
            .map(|i| {
                parsed
                    .hmac
                    .get(i..i + 2)
                    .and_then(|v| u8::from_str_radix(v, 16).ok())
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| error(ErrorCode::IntegrityFailure, "invalid manifest hmac"))?;
        // Projected, not passed through: unknown per-entry keys are ignored, so
        // they must not enter the signed bytes either.
        let files_value = manifest::canonical_files(entries);
        let canonical = manifest::signed_bytes(
            parsed.created_at,
            &files_value,
            fingerprint,
            match (
                parsed.format,
                parsed.wefton_version,
                parsed.store_format,
                parsed.audit_cut,
            ) {
                (Some(_), Some(_), Some(_), Some(audit_cut)) => {
                    let object = value.as_object().expect("parsed manifest object");
                    Some(manifest::SignedV1 {
                        wefton_version: object.get("weftonVersion").expect("signed wefton version"),
                        store_format: object.get("storeFormat").expect("signed store format"),
                        audit_cut,
                    })
                }
                _ => None,
            },
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(&request.key._bytes)
            .map_err(|_| error(ErrorCode::InvalidInput, "invalid backup key"))?;
        mac.update(&canonical);
        mac.verify_slice(&decoded)
            .map_err(|_| error(ErrorCode::IntegrityFailure, "manifest hmac mismatch"))?;
    }
    // Every entry is validated before anything is written: names, duplicates, and
    // the sizes the space check runs on.
    struct Staged<'a> {
        name: &'a str,
        hash: &'a str,
        size: u64,
        target: PathBuf,
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut staged: Vec<Staged<'_>> = Vec::new();
    let mut projects: Vec<&str> = Vec::new();
    let mut saw_root = false;
    let mut saw_active_audit = false;
    let mut saw_mark = false;
    for entry in entries {
        let Some(entry) = manifest::manifest_entry(entry) else {
            return Err(error(ErrorCode::IntegrityFailure, "invalid manifest entry"));
        };
        let name = entry.name;
        let hash = entry.sha256;
        let size = entry.bytes;
        if parsed.legacy && name == "backup.key" {
            continue;
        }
        let project = project_snapshot_id(name);
        if !snapshot_names::is_snapshot_payload_name(name) || !seen.insert(name) {
            return Err(error(ErrorCode::IntegrityFailure, "invalid manifest entry"));
        }
        let target: PathBuf = if let Some(project) = project {
            projects.push(project);
            PathBuf::from(format!("projects/{project}/wefton.db"))
        } else if name == "state.sqlite" {
            saw_root = true;
            PathBuf::from("wefton.db")
        } else {
            if name == wefton_foundation::AUDIT_LOG_FILE {
                saw_active_audit = true;
            }
            if name == ".wefton-made" {
                saw_mark = true;
            }
            PathBuf::from(name)
        };
        staged.push(Staged {
            name,
            hash,
            size,
            target,
        });
    }
    if !saw_root {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "invalid manifest entries",
        ));
    }
    // The promoted log is written in addition to the legacy file.
    let promoted = staged
        .iter()
        .find(|file| !saw_active_audit && file.name == wefton_foundation::LEGACY_AUDIT_LOG_FILE);
    let extra = promoted.map_or(0, |file| file.size);
    let mut needed = staged.iter().try_fold(extra, |total, file| {
        total
            .checked_add(file.size)
            .ok_or_else(|| error(ErrorCode::IoError, "restore size overflow"))
    })?;
    if request.secret_key.is_some() {
        needed = needed
            .checked_add(crate::st_backup::secret_key_bytes() as u64)
            .ok_or_else(|| error(ErrorCode::IoError, "restore size overflow"))?;
    }
    check_space(&request.data_dir, needed)?;
    // Every hash is proven before the marker goes in: a tampered backup fails here
    // and leaves the target folder empty. The per-file checks below stay as the
    // guard against a source that changes between the two passes.
    for file in &staged {
        publish::verify_digest(source.as_ref(), Path::new(file.name), file.size, file.hash)?;
    }
    // The marker goes in before anything else is written and comes out only after
    // everything was written, so a data directory left by a failed or interrupted
    // restore keeps it and is refused at use. It is never removed on failure.
    let mut marker = target.create_file(
        Path::new(wefton_foundation::RESTORE_INCOMPLETE_FILE),
        b"This data directory holds an unfinished restore. Remove it and restore again into a new folder.\n",
        0o600,
    )?;
    marker.sync()?;
    // Rollback records: relative paths, never held entries (see publish).
    // File paths are named before their write, so a failed copy still rolls
    // its partial file back; folders are named after their atomic creation.
    let mut restored_paths: Vec<String> = Vec::new();
    let mut created_dirs: Vec<(String, wefton_state_ports::filesystem::EntryIdentity)> = Vec::new();
    let result = (|| {
        // Every parent folder, shallow first. Each project file also gets the
        // `locks` folder beside it that the store expects.
        let mut parents: std::collections::BTreeSet<String> = staged
            .iter()
            .flat_map(|file| {
                let mut chain = Vec::new();
                let mut rest = file
                    .target
                    .to_str()
                    .and_then(|path| path.rsplit_once('/').map(|(dir, _)| dir))
                    .unwrap_or("");
                while !rest.is_empty() {
                    chain.push(rest.to_owned());
                    rest = rest.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
                }
                chain
            })
            .collect();
        for id in &projects {
            parents.insert(format!("projects/{id}/locks"));
        }
        let mut parents: Vec<String> = parents.into_iter().collect();
        parents.sort_by_key(|parent| parent.len());
        for parent in &parents {
            let entry = target.create_directory(Path::new(parent))?;
            created_dirs.push((parent.clone(), entry.identity()));
        }
        for file in &staged {
            restored_paths.push(file.target.to_string_lossy().into_owned());
            if file.name == ".wefton-made" {
                // The payload proves the backup's mark; the restored folder gets a
                // fresh one with its own path, so it stays proven after the move.
                publish::verify_digest(
                    source.as_ref(),
                    Path::new(file.name),
                    file.size,
                    file.hash,
                )?;
                let real = std::fs::canonicalize(&request.data_dir)
                    .unwrap_or_else(|_| request.data_dir.clone());
                // The same two lines `data_mark` writes; the layout version stays 1.
                let mark = format!("wefton-data 1\n{}\n", real.display());
                let mut entry = target.create_file(Path::new(file.name), mark.as_bytes(), 0o600)?;
                entry.sync()?;
            } else {
                drop(publish::copy_verified(
                    source.as_ref(),
                    Path::new(file.name),
                    target.as_ref(),
                    &file.target,
                    file.size,
                    file.hash,
                )?);
            }
        }
        // A legacy-only backup still fills today's active audit file.
        if let Some(legacy) = promoted {
            restored_paths.push(wefton_foundation::AUDIT_LOG_FILE.to_owned());
            drop(publish::copy_verified(
                source.as_ref(),
                Path::new(legacy.name),
                target.as_ref(),
                Path::new(wefton_foundation::AUDIT_LOG_FILE),
                legacy.size,
                legacy.hash,
            )?);
        }
        if let Some(key) = &request.secret_key {
            restored_paths.push("secret.key".to_owned());
            let mut entry = target.create_file(Path::new("secret.key"), &key._bytes, 0o600)?;
            entry.sync()?;
        }
        if !saw_mark {
            // Old backups carry no mark; the restored folder is wefton's own, so it
            // is marked rather than left unproven.
            let real = std::fs::canonicalize(&request.data_dir)
                .unwrap_or_else(|_| request.data_dir.clone());
            let mark = format!("wefton-data 1\n{}\n", real.display());
            restored_paths.push(".wefton-made".to_owned());
            let mut entry =
                target.create_file(Path::new(".wefton-made"), mark.as_bytes(), 0o600)?;
            entry.sync()?;
        }
        // `projects` holds only project folders, never a restored file
        // directly, so no file sync above flushes it: flush it explicitly
        // before the marker comes out.
        if !projects.is_empty() {
            target.sync_directory(Path::new("projects"))?;
        }
        // The backup was one moment; the restored audit tail must be that moment.
        if let Some(cut) = parsed.audit_cut {
            check_audit_cut(&request.data_dir, cut)?;
        }
        let (skipped, skipped_overflow) = manifest_skipped(&value);
        Ok(RestoreResult {
            restored: std::mem::take(&mut restored_paths),
            unverified: parsed.legacy,
            marker_removed: true,
            skipped,
            skipped_overflow,
        })
    })();
    let mut restored = result.map_err(|failure| {
        rollback_paths(
            target.as_ref(),
            std::collections::HashSet::new(),
            std::mem::take(&mut restored_paths),
            std::mem::take(&mut created_dirs),
            failure,
        )
    })?;
    // The restore itself is complete at this point; a marker that cannot be
    // removed must not turn it into a failure that bricks the directory.
    restored.marker_removed = marker.remove().is_ok();
    Ok(restored)
}

/// A backup folder without its manifest: the manifest is published last, so this is a
/// backup that did not finish.
fn incomplete_backup(dir: &std::path::Path) -> wefton_foundation::core_error::WeftonError {
    let dir = dir.display();
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
        message: format!(
            "incomplete backup: {dir} has no manifest.json, so the backup did not finish; make a new backup / 備份不完整：{dir} 沒有 manifest.json，表示備份未完成；請重新建立備份"
        ),
        details: [(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("backup_incomplete".into()),
        )]
        .into(),
    }
}
