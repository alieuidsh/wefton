use crate::review_assign::{
    changed_files::is_protected,
    instruction_files::{POLICY, policy_for, require_policy},
};
use std::collections::BTreeMap;
use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary, FilesystemPort};
use wefton_state_ports::store::StoredRecord;

use super::line_diff::unified_diff;
use super::support::{as_object, refuse, str_of, text, u64_of, unsigned};
use super::{
    PatchChange, PatchRefusal, PatchReturnOutcome, PatchSkip, ReturnedPatch, ReviewRecorder,
    patch_max_bytes, patch_max_inventory_entries,
};
use crate::review_copy::base_manifest::{
    BaseManifest, TreeEntry, entry_present, open_directory, read_base_manifest, read_copied,
    walk_tree,
};
use crate::review_copy::instructions::{self, Guarded, protects_alias, protects_path, valid_oid};
use crate::review_copy::{DESCRIPTOR_NAME, parse_json_text};
use wefton_execution_ports::process::GitRunPort;
use wefton_foundation::sha256_hex;

mod parts;
pub(super) use parts::aggregate;

const FILE_MAX_BYTES: usize = 1024 * 1024;
const REPORT_NAMES: [&str; 2] = ["TASK_REPORT", "TASK_REPORT.md"];
pub(super) const ARTIFACT_REPAIR_KEY: &str = "repairDiffSha256";

/// The one sentence a repair on Windows is refused with, recorded with the
/// verdict: the review repository is unavailable there.
pub(crate) const WINDOWS_REPAIR_REFUSAL: &str = "reviewer repairs are not applied on Windows: the review repository is unavailable there, so the worker applies the repair by hand / Windows 上不套用審查者的修補：審查儲存庫在該處無法使用，請工作者自行套用修補。";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepairFile {
    path: String,
    before_sha256: String,
    after_sha256: String,
    changed_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Repair {
    policy: String,
    diff: String,
    diff_sha256: String,
    files: Vec<RepairFile>,
    changed_lines: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Export {
    NoCopy,
    Unchanged,
    Repair(Repair),
    Refused(PatchRefusal),
    Infrastructure(WeftonError),
}

fn infrastructure(message: &str, reason: &str) -> WeftonError {
    refuse(ErrorCode::IoError, message, reason)
}

pub(crate) fn refusal_text(refusal: &PatchRefusal) -> &'static str {
    match refusal {
        PatchRefusal::Bytes => "bytes",
        PatchRefusal::Files => "files",
        PatchRefusal::Lines => "lines",
        PatchRefusal::PathInvalid => "path_invalid",
        PatchRefusal::PathEscape => "path_escape",
        PatchRefusal::OutOfScope => "out_of_scope",
        PatchRefusal::Binary => "binary",
        PatchRefusal::Move => "move",
        PatchRefusal::NewFile => "new_file",
        PatchRefusal::DeletedFile => "deleted_file",
        PatchRefusal::Mode => "mode",
        PatchRefusal::Link => "link",
        PatchRefusal::BaseMismatch => "base_mismatch",
        PatchRefusal::CopyChanged => "copy_changed",
        PatchRefusal::Secret => "secret",
        PatchRefusal::NotAuthor => "not_author",
        PatchRefusal::Incomplete => "incomplete",
        PatchRefusal::UnknownChange => "unknown_change",
        PatchRefusal::DuplicateChange => "duplicate_change",
        PatchRefusal::ReasonInvalid => "reason_invalid",
        PatchRefusal::ReasonTooLong => "reason_too_long",
        PatchRefusal::DecisionConflict => "decision_conflict",
        PatchRefusal::HashMismatch => "hash_mismatch",
        PatchRefusal::PatchUnknown => "patch_unknown",
        PatchRefusal::Undecided => "undecided",
        PatchRefusal::Windows => WINDOWS_REPAIR_REFUSAL,
    }
}

fn refusal_from(value: &str) -> Option<PatchRefusal> {
    [
        PatchRefusal::Bytes,
        PatchRefusal::Files,
        PatchRefusal::Lines,
        PatchRefusal::PathInvalid,
        PatchRefusal::PathEscape,
        PatchRefusal::OutOfScope,
        PatchRefusal::Binary,
        PatchRefusal::Move,
        PatchRefusal::NewFile,
        PatchRefusal::DeletedFile,
        PatchRefusal::Mode,
        PatchRefusal::Link,
        PatchRefusal::BaseMismatch,
        PatchRefusal::CopyChanged,
        PatchRefusal::Secret,
        PatchRefusal::NotAuthor,
        PatchRefusal::Incomplete,
        PatchRefusal::UnknownChange,
        PatchRefusal::DuplicateChange,
        PatchRefusal::ReasonInvalid,
        PatchRefusal::ReasonTooLong,
        PatchRefusal::DecisionConflict,
        PatchRefusal::HashMismatch,
        PatchRefusal::PatchUnknown,
        PatchRefusal::Undecided,
        PatchRefusal::Windows,
    ]
    .into_iter()
    .find(|refusal| refusal_text(refusal) == value)
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\n', '\r', '\0'])
        && (!cfg!(windows) || !path.contains('\\'))
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn ordinary_root(path: &std::path::Path) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return std::path::PathBuf::from(rest);
    }
    path.to_path_buf()
}

fn excluded(path: &str) -> bool {
    REPORT_NAMES.contains(&path)
}

pub(crate) fn malformed_copy() -> Export {
    Export::Infrastructure(infrastructure(
        "the attached review copy is invalid",
        "review_copy_invalid",
    ))
}

pub(crate) fn export(
    recorder: &ReviewRecorder,
    task: &StoredRecord,
) -> Result<Export, WeftonError> {
    export_copy(recorder, task, task.fields.get("reviewCopy"))
}

pub(super) fn export_copy(
    recorder: &ReviewRecorder,
    task: &StoredRecord,
    copy: Option<&JsonValue>,
) -> Result<Export, WeftonError> {
    let Some(value) = copy else {
        return Ok(Export::NoCopy);
    };
    if *value == JsonValue::Null {
        return Ok(Export::NoCopy);
    }
    // A missing or temporarily unreadable mod must leave the copy and verdict
    // untouched, so that the same review can be retried when it is available.
    let settings =
        super::repair_settings(recorder._state.as_ref(), task).map_err(|mut error| {
            error
                .details
                .insert("repair_copy_retryable".into(), JsonValue::Bool(true));
            error
        })?;
    Ok(
        match export_checked(recorder, task, value, cfg!(windows), &settings) {
            Ok(found) => found,
            Err(error) => Export::Infrastructure(error),
        },
    )
}

/// The caller must not clean up the review copy on this temporary failure.
pub(super) fn keep_copy_for_retry(error: &WeftonError) -> bool {
    error.details.get("repair_copy_retryable") == Some(&JsonValue::Bool(true))
}

fn export_checked(
    recorder: &ReviewRecorder,
    task: &StoredRecord,
    value: &JsonValue,
    windows: bool,
    settings: &wefton_mods::model::ReviewSettings,
) -> Result<Export, WeftonError> {
    let max_files = settings.repair_files as usize;
    let max_lines = settings.repair_lines as usize;
    let fs = recorder._state.filesystem();
    let copy = crate::review_copy::binding::parse_stored_copy(value)?;
    if copy.reviewer_agent_id.is_empty() {
        return Err(infrastructure(
            "review copy has no owner",
            "review_copy_owner_missing",
        ));
    }
    let root = if copy.root_dir.as_os_str().is_empty() {
        copy.dir
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_default()
    } else {
        copy.root_dir.clone()
    };
    if root.as_os_str().is_empty()
        || ordinary_root(&copy.dir) != ordinary_root(&root).join("work").join("files")
    {
        return Err(infrastructure(
            "the attached review copy has an invalid layout",
            "review_copy_layout_invalid",
        ));
    }
    let copies_root = ordinary_root(&fs.bound_data_root()?).join("review-copies");
    if ordinary_root(&root).parent() != Some(copies_root.as_path()) {
        return Err(infrastructure(
            "the attached review copy is outside the bound data directory",
            "review_copy_outside_root",
        ));
    }
    if !entry_present(fs, &root)? {
        return Ok(Export::NoCopy);
    }
    let Some(manifest) = read_base_manifest(fs, &root)? else {
        return Ok(Export::Refused(PatchRefusal::Incomplete));
    };
    if manifest.source != copy.isolation.source {
        return Ok(Export::Refused(PatchRefusal::BaseMismatch));
    }
    if manifest.truncated {
        return export_oversized(
            recorder,
            task,
            &copy,
            &manifest,
            &root,
            (windows, max_files, max_lines),
        );
    }
    let guard = policy_for(&fs.bound_data_root()?)?;
    let boundary = open_directory(fs, &copy.dir)?;
    let changed = changed_files(boundary.as_ref(), &manifest, max_files, &guard);
    let closed = boundary.close();
    let changed = match changed? {
        Ok(changed) => changed,
        Err(refusal) => return Ok(Export::Refused(refusal)),
    };
    closed?;
    if changed.is_empty() {
        return Ok(Export::Unchanged);
    }
    if windows {
        return Ok(Export::Refused(PatchRefusal::Windows));
    }
    if changed.len() > max_files {
        return Ok(Export::Refused(PatchRefusal::Files));
    }
    if let Some(git) = recorder._copies._git.as_deref()
        && let (Some(tip), _) = descriptor_commits(fs, &root)?
    {
        if binding_disagrees(recorder, task, &root, &tip)? {
            return Err(malformed_descriptor());
        }
        let data = fs.bound_data_root()?;
        let trust = crate::review_repo::ScopedReviewRepo::create_with_git(
            git,
            fs,
            &data,
            &manifest.source,
        )?;
        return diff_files(
            &manifest,
            &changed,
            max_lines,
            guard.policy_fingerprint(),
            |path, expected| {
                let spec = format!("{tip}:{path}");
                let bytes = trust
                    .repo()
                    .output(git, &["cat-file", "blob", &spec], None)?;
                Ok(
                    (bytes.len() <= FILE_MAX_BYTES && sha256_hex(&bytes) == expected)
                        .then_some(bytes),
                )
            },
        );
    }
    build_repair(
        fs,
        &manifest,
        changed,
        max_lines,
        guard.policy_fingerprint(),
    )
}

type Changed = Vec<(String, Vec<u8>)>;

fn changed_files(
    boundary: &dyn FilesystemBoundary,
    manifest: &BaseManifest,
    max_files: usize,
    guard: &wefton_code_index::exclusions::ExclusionEngine,
) -> Result<Result<Changed, PatchRefusal>, WeftonError> {
    // What the reviewer added (builds, tests, notes) stays in the throw-away
    // copy: only what was copied out of the commit is compared.
    let copied: std::collections::BTreeSet<&str> = manifest
        .files
        .keys()
        .chain(manifest.links.keys())
        .flat_map(|path| {
            path.match_indices('/')
                .map(|(end, _)| &path[..end])
                .chain([path.as_str()])
        })
        .collect();
    let wanted = |path: &str| copied.contains(path);
    let walk = match walk_tree(boundary, patch_max_inventory_entries(), &wanted) {
        Ok(walk) => walk,
        Err(error) if error.details.get("reason") == Some(&text("path_invalid")) => {
            return Ok(Err(PatchRefusal::PathInvalid));
        }
        Err(error) => return Err(error),
    };
    if walk.truncated {
        return Ok(Err(PatchRefusal::Incomplete));
    }
    let mut changed = Vec::new();
    for (path, entry) in &walk.entries {
        if excluded(path) {
            continue;
        }
        if is_protected(guard, &manifest.source, path).is_some() {
            return Ok(Err(PatchRefusal::Secret));
        }
        let identity = match entry {
            TreeEntry::Link(target) => {
                if manifest.links.get(path) != Some(target) {
                    return Ok(Err(PatchRefusal::Link));
                }
                continue;
            }
            TreeEntry::Other => return Ok(Err(PatchRefusal::NewFile)),
            TreeEntry::File(identity) => identity,
        };
        if manifest.links.contains_key(path) {
            return Ok(Err(PatchRefusal::Link));
        }
        let Some(base) = manifest.files.get(path) else {
            // A file where the commit has a folder.
            return Ok(Err(PatchRefusal::NewFile));
        };
        if let Some(mode) = base.mode {
            match boundary.file_mode(Path::new(path), identity) {
                Ok(now) if now != mode => return Ok(Err(PatchRefusal::Mode)),
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::Unsupported => {}
                Err(error) => return Err(error),
            }
        }
        // An unchanged large file may be as large as the recorded base. A
        // larger replacement can only be a repair when it fits the patch cap.
        let found = boundary
            .digest_file(Path::new(path), base.size.max(FILE_MAX_BYTES as u64))
            .and_then(|(length, sha256)| {
                if sha256 == base.sha256 {
                    Ok(None)
                } else if length > FILE_MAX_BYTES as u64 {
                    Err(WeftonError {
                        code: ErrorCode::LimitExceeded,
                        message: "file is larger than a patch may be".into(),
                        details: Default::default(),
                    })
                } else {
                    // The length above is at most FILE_MAX_BYTES already;
                    // one byte past it catches a file that grew since.
                    read_copied(boundary, path, FILE_MAX_BYTES.saturating_add(1)).map(Some)
                }
            });
        let changed_bytes = match found {
            Ok(bytes) => bytes,
            Err(error) if error.code == ErrorCode::LimitExceeded => {
                return Ok(Err(PatchRefusal::Bytes));
            }
            Err(error) => return Err(error),
        };
        if let Some(bytes) = changed_bytes {
            if !safe_path(path) {
                return Ok(Err(PatchRefusal::PathInvalid));
            }
            changed.push((path.clone(), bytes));
            if changed.len() > max_files {
                return Ok(Err(PatchRefusal::Files));
            }
        }
    }
    for path in manifest.files.keys().chain(manifest.links.keys()) {
        if !excluded(path) && !walk.entries.contains_key(path) {
            return Ok(Err(PatchRefusal::DeletedFile));
        }
    }
    Ok(Ok(changed))
}

fn read_base(
    boundary: &dyn FilesystemBoundary,
    path: &str,
    expected_sha256: &str,
) -> Result<Option<Vec<u8>>, WeftonError> {
    let relative = Path::new(path);
    match boundary.stat(relative)? {
        Some(identity) if identity.kind == EntryKind::File => {}
        _ => return Ok(None),
    }
    if boundary.read_link(relative)?.is_some() {
        return Ok(None);
    }
    let bytes = match boundary.read_bounded(relative, FILE_MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(error) if error.code == ErrorCode::LimitExceeded => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok((sha256_hex(&bytes) == expected_sha256).then_some(bytes))
}

fn build_repair(
    fs: &dyn FilesystemPort,
    manifest: &BaseManifest,
    changed: Changed,
    max_lines: usize,
    policy: &str,
) -> Result<Export, WeftonError> {
    for (path, after) in &changed {
        let before_size = manifest.files.get(path).map_or(0, |file| file.size);
        if after.len() > FILE_MAX_BYTES || before_size > FILE_MAX_BYTES as u64 {
            return Ok(Export::Refused(PatchRefusal::Bytes));
        }
        if after.contains(&0) || std::str::from_utf8(after).is_err() {
            return Ok(Export::Refused(PatchRefusal::Binary));
        }
    }
    let source = open_directory(fs, &manifest.source).map_err(|_| {
        infrastructure(
            "the submitted worktree of the review copy cannot be opened",
            "review_copy_source_unavailable",
        )
    })?;
    let built = diff_files(manifest, &changed, max_lines, policy, |path, sha| {
        read_base(source.as_ref(), path, sha)
    });
    let closed = source.close();
    let built = built?;
    closed?;
    Ok(built)
}

fn diff_files(
    manifest: &BaseManifest,
    changed: &Changed,
    max_lines: usize,
    policy: &str,
    before_bytes: impl Fn(&str, &str) -> Result<Option<Vec<u8>>, WeftonError>,
) -> Result<Export, WeftonError> {
    let mut diff = String::new();
    let mut files = Vec::new();
    let mut total = 0;
    for (path, after) in changed {
        let Some(base) = manifest.files.get(path) else {
            return Ok(Export::Refused(PatchRefusal::NewFile));
        };
        if base.size > FILE_MAX_BYTES as u64 || after.len() > FILE_MAX_BYTES {
            return Ok(Export::Refused(PatchRefusal::Bytes));
        }
        let Some(before) = before_bytes(path, &base.sha256)? else {
            return Ok(Export::Refused(PatchRefusal::BaseMismatch));
        };
        let (Ok(before_text), Ok(after_text)) =
            (std::str::from_utf8(&before), std::str::from_utf8(after))
        else {
            return Ok(Export::Refused(PatchRefusal::Binary));
        };
        if before.contains(&0) || after.contains(&0) {
            return Ok(Export::Refused(PatchRefusal::Binary));
        }

        let Some(file) = unified_diff(path, before_text, after_text, max_lines + 1) else {
            return Ok(Export::Refused(PatchRefusal::Lines));
        };
        total += file.budget_lines(path);
        diff.push_str(&file.text);
        files.push(RepairFile {
            path: path.clone(),
            before_sha256: base.sha256.clone(),
            after_sha256: sha256_hex(after),
            changed_lines: file.changed_lines,
        });
    }
    if total > max_lines {
        return Ok(Export::Refused(PatchRefusal::Lines));
    }
    if diff.len() > patch_max_bytes() {
        return Ok(Export::Refused(PatchRefusal::Bytes));
    }
    Ok(Export::Repair(Repair {
        policy: policy.into(),
        diff_sha256: sha256_hex(diff.as_bytes()),
        diff,
        files,
        changed_lines: total,
    }))
}

fn repair_json(repair: &Repair) -> JsonValue {
    let files = repair
        .files
        .iter()
        .map(|file| {
            JsonValue::Object(BTreeMap::from([
                ("path".to_string(), text(&file.path)),
                ("beforeSha256".to_string(), text(&file.before_sha256)),
                ("afterSha256".to_string(), text(&file.after_sha256)),
                (
                    "changedLines".to_string(),
                    unsigned(file.changed_lines as u64),
                ),
            ]))
        })
        .collect();
    JsonValue::Object(BTreeMap::from([
        (POLICY.into(), text(&repair.policy)),
        ("diff".to_string(), text(&repair.diff)),
        ("diffSha256".to_string(), text(&repair.diff_sha256)),
        ("files".to_string(), JsonValue::Array(files)),
        (
            "changedLines".to_string(),
            unsigned(repair.changed_lines as u64),
        ),
        (
            "filesChanged".to_string(),
            unsigned(repair.files.len() as u64),
        ),
    ]))
}

pub(crate) fn apply(
    review: &mut JsonValue,
    artifact: &mut Option<JsonValue>,
    export: &Export,
    verdict: &Verdict,
    read_only: bool,
) {
    let JsonValue::Object(map) = review else {
        return;
    };
    let refused = match export {
        Export::Refused(refusal) => Some(refusal_text(refusal)),
        Export::Infrastructure(_) => Some("infrastructure"),
        _ => None,
    };
    let outcome = match (verdict, export) {
        (Verdict::Fail, _) => "fail",
        (Verdict::Pass, Export::Repair(_)) => "pass_with_repair",
        (Verdict::Pass, _) if refused.is_some() => "pass_repair_refused",
        (Verdict::Pass, _) => "pass",
    };
    map.insert("outcome".to_string(), text(outcome));
    if matches!(export, Export::NoCopy | Export::Unchanged) {
        let skip = if *verdict == Verdict::Pass {
            "pass"
        } else if read_only {
            "read_only"
        } else if matches!(export, Export::Unchanged) {
            "unchanged"
        } else {
            "no_copy"
        };
        map.insert("patchSkip".to_string(), text(skip));
    }
    if let Some(reason) = refused {
        map.insert("repairRefused".to_string(), text(reason));
    }
    if let Export::Infrastructure(error) = export {
        map.insert("repairError".into(), error_value(error));
    }
    let Export::Repair(repair) = export else {
        return;
    };
    map.insert("repair".to_string(), repair_json(repair));
    for value in [map.get_mut("artifact"), artifact.as_mut()]
        .into_iter()
        .flatten()
    {
        if let JsonValue::Object(fields) = value {
            fields.insert(ARTIFACT_REPAIR_KEY.to_string(), text(&repair.diff_sha256));
        }
    }
}

pub(crate) fn patch_return(export: &Export, review_id: &str) -> Option<PatchReturnOutcome> {
    match export {
        Export::NoCopy | Export::Unchanged => None,
        Export::Repair(repair) => Some(PatchReturnOutcome::Returned {
            artifact_ref: review_id.to_string(),
            diff_sha256: repair.diff_sha256.clone(),
        }),
        Export::Refused(refusal) => Some(PatchReturnOutcome::Refused(refusal.clone())),
        Export::Infrastructure(error) => Some(PatchReturnOutcome::Infrastructure(error.clone())),
    }
}

pub(crate) fn preview(export: Export, review_id: &str) -> PatchReturnOutcome {
    match export {
        Export::NoCopy => PatchReturnOutcome::NoDiff(PatchSkip::NoCopy),
        Export::Unchanged => PatchReturnOutcome::NoDiff(PatchSkip::Unchanged),
        other => patch_return(&other, review_id)
            .unwrap_or(PatchReturnOutcome::NoDiff(PatchSkip::Unchanged)),
    }
}

pub(crate) fn replayed(review: &BTreeMap<String, JsonValue>) -> Option<PatchReturnOutcome> {
    if let Some(JsonValue::Object(repair)) = review.get("repair") {
        return Some(PatchReturnOutcome::Returned {
            artifact_ref: str_of(review, "id"),
            diff_sha256: str_of(repair, "diffSha256"),
        });
    }
    if let Some(JsonValue::String(skip)) = review.get("patchSkip") {
        let skip = match skip.as_str() {
            "pass" => PatchSkip::Pass,
            "read_only" => PatchSkip::ReadOnly,
            "unchanged" => PatchSkip::Unchanged,
            "no_copy" => PatchSkip::NoCopy,
            _ => return None,
        };
        return Some(PatchReturnOutcome::NoDiff(skip));
    }
    match review.get("repairRefused") {
        Some(JsonValue::String(reason)) if reason == "infrastructure" => {
            let error = review
                .get("repairError")
                .and_then(error_from)
                .unwrap_or_else(|| {
                    infrastructure(
                        "the repair export failed when this verdict was recorded",
                        "repair_export_failed",
                    )
                });
            Some(PatchReturnOutcome::Infrastructure(error))
        }
        Some(JsonValue::String(reason)) => refusal_from(reason).map(PatchReturnOutcome::Refused),
        _ => None,
    }
}

fn error_value(error: &WeftonError) -> JsonValue {
    let error = wefton_foundation::core_error::wefton_error(
        error.code,
        &error.message,
        &error.details,
        &wefton_foundation::redact::held_value_registry(),
    );
    JsonValue::Object(BTreeMap::from([
        (
            "code".into(),
            text(&wefton_foundation::core_error::error_code_text(error.code)),
        ),
        ("message".into(), text(&error.message)),
        ("details".into(), JsonValue::Object(error.details)),
    ]))
}

fn error_from(value: &JsonValue) -> Option<WeftonError> {
    let stored = as_object(value)?;
    let code = [
        ErrorCode::InvalidInput,
        ErrorCode::NotFound,
        ErrorCode::Conflict,
        ErrorCode::Forbidden,
        ErrorCode::ApprovalRequired,
        ErrorCode::LimitExceeded,
        ErrorCode::CycleDetected,
        ErrorCode::InvalidTransition,
        ErrorCode::StaleEpoch,
        ErrorCode::Unsupported,
        ErrorCode::PluginNotReady,
        ErrorCode::Incompatible,
        ErrorCode::IntegrityFailure,
        ErrorCode::IoError,
    ]
    .into_iter()
    .find(|code| wefton_foundation::core_error::error_code_text(*code) == str_of(stored, "code"))?;
    let JsonValue::Object(details) = stored.get("details")? else {
        return None;
    };
    Some(WeftonError {
        code,
        message: str_of(stored, "message"),
        details: details.clone(),
    })
}

pub(crate) fn cleanup_error(task: &StoredRecord, review_id: &str) -> Option<WeftonError> {
    task.fields
        .get("reviewCleanupErrors")
        .and_then(as_object)?
        .get(review_id)
        .and_then(error_from)
}

pub(crate) fn remember_cleanup_error(
    store: &dyn wefton_state_ports::store::StorePort,
    task_id: &str,
    review_id: &str,
    error: &WeftonError,
) -> Result<WeftonError, WeftonError> {
    let encoded = error_value(error);
    let safe = error_from(&encoded)
        .ok_or_else(|| infrastructure("cannot encode cleanup error", "repair_cleanup_error"))?;
    let current = store
        .get("tasks", task_id)?
        .ok_or_else(|| infrastructure("task not found", "task_not_found"))?;
    store.update("tasks", task_id, Some(current.version), &mut |row| {
        let errors = row
            .fields
            .entry("reviewCleanupErrors".into())
            .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
        let JsonValue::Object(errors) = errors else {
            return Err(infrastructure(
                "invalid cleanup errors",
                "repair_cleanup_error",
            ));
        };
        errors
            .entry(review_id.to_string())
            .or_insert_with(|| encoded.clone());
        Ok(Some(row.clone()))
    })?;
    Ok(safe)
}

pub(crate) fn unbound_artifact(artifact: &JsonValue) -> JsonValue {
    let mut plain = artifact.clone();
    if let JsonValue::Object(fields) = &mut plain {
        fields.remove(ARTIFACT_REPAIR_KEY);
    }
    plain
}

fn first_hunks(diff: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("--- a/") {
            current = Some(path.to_string());
        } else if line.starts_with("@@ ")
            && let Some(path) = current.take()
        {
            found.insert(path, line.to_string());
        }
    }
    found
}

fn patch_unknown() -> WeftonError {
    refuse(
        ErrorCode::NotFound,
        "no stored repair matches this review",
        "patch_unknown",
    )
}

pub(crate) fn stored_patch(
    data: &Path,
    task: &StoredRecord,
    artifact_ref: &str,
) -> Result<ReturnedPatch, WeftonError> {
    let Some(JsonValue::Array(reviews)) = task.fields.get("reviews") else {
        return Err(patch_unknown());
    };
    let review = reviews
        .iter()
        .filter_map(as_object)
        .find(|review| !artifact_ref.is_empty() && str_of(review, "id") == artifact_ref)
        .ok_or_else(patch_unknown)?;
    let Some(repair) = review.get("repair").and_then(as_object) else {
        return Err(patch_unknown());
    };
    // A reviewer edit may never have become a Git object. When its
    // provenance is stale refuse the whole edit and request a new review.
    require_policy(
        data,
        crate::review_assign::lifecycle::string(repair, POLICY),
    )?;
    let diff = str_of(repair, "diff");
    let diff_sha256 = str_of(repair, "diffSha256");
    if diff.is_empty()
        || diff.len() > patch_max_bytes() * crate::review::parts::MAX_PARTS
        || sha256_hex(diff.as_bytes()) != diff_sha256
    {
        return Err(patch_unknown());
    }
    let hunks = first_hunks(&diff);
    let changes = match repair.get("files") {
        Some(JsonValue::Array(files)) => files
            .iter()
            .filter_map(as_object)
            .enumerate()
            .map(|(index, file)| {
                let path = str_of(file, "path");
                PatchChange {
                    change_id: format!("{artifact_ref}#{}", index + 1),
                    hunk_header: hunks.get(&path).cloned().unwrap_or_default(),
                    path,
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    let artifact = review.get("artifact").and_then(as_object);
    let artifact_id = artifact
        .map(|map| str_of(map, "id"))
        .filter(|id| !id.is_empty())
        .or_else(|| artifact.map(|map| str_of(map, "head")))
        .unwrap_or_default();
    Ok(ReturnedPatch {
        artifact_ref: artifact_ref.to_string(),
        task_id: task.id.clone(),
        author_agent_id: str_of(&task.fields, "assignee"),
        report_revision: u64_of(review, "reportRevision", 1),
        review_id: str_of(review, "id"),
        round: u32::try_from(u64_of(&task.fields, "reworkRound", 0)).unwrap_or(u32::MAX),
        artifact_id,
        copy_identity: wefton_state_ports::filesystem::EntryIdentity {
            device: 0,
            inode: 0,
            birth_time: std::time::SystemTime::UNIX_EPOCH,
            kind: EntryKind::Directory,
        },
        diff_sha256,
        diff_bytes: diff.into_bytes(),
        changes,
    })
}

// A repair of at most two files does not need a list of the whole tree: the
// changed files are compared with the base commit through git. Both scans
// below stream (the commit listing, the copy walk) and keep only a bounded
// chunk plus the at most two changed files, so a repository of any size gets
// its repair. Whatever cannot be verified is refused, never guessed.

/// Entries one fallback scan compares at most: the same bound as the copy itself.
const FALLBACK_MAX_ENTRIES: usize = 500_000;
/// Paths per git batch call: bounded memory, one process per chunk.
const FALLBACK_BATCH: usize = 1000;
/// The most one base instruction file may hold to be verified byte for byte
/// (the copy installs 8 MiB of them in total, so each holds less).
const FALLBACK_BASE_FILE_MAX: usize = 8 * 1024 * 1024;
/// The longest target a compared link may have: the copy refuses longer ones.
const FALLBACK_LINK_MAX: u64 = 4096;

fn truncated_unavailable(reason: &str) -> WeftonError {
    infrastructure(
        "the submitted worktree of the review copy cannot be read through git",
        reason,
    )
}

/// The commits the copy was made from: the tip it holds and the base its
/// instruction files were cut from. Both are the copy's own record, so a
/// repair compares against the same commits even when the task moved on. A
/// recorded value that is not an object id is tampering, not absence.
fn descriptor_commits(
    fs: &dyn FilesystemPort,
    envelope: &Path,
) -> Result<(Option<String>, Option<String>), WeftonError> {
    let boundary = open_directory(fs, envelope)?;
    let read = (|| {
        match boundary.stat(Path::new(DESCRIPTOR_NAME))? {
            Some(identity) if identity.kind == EntryKind::File => {}
            _ => return Ok((None, None)),
        }
        if boundary.read_link(Path::new(DESCRIPTOR_NAME))?.is_some() {
            return Ok((None, None));
        }
        let bytes = boundary.read_bounded(Path::new(DESCRIPTOR_NAME), 1024 * 1024)?;
        let text = String::from_utf8(bytes).map_err(|_| malformed_descriptor())?;
        let Some(descriptor) = crate::review_copy::fs_walk::parse_descriptor(&text) else {
            return Err(malformed_descriptor());
        };
        if !crate::review_copy::fs_walk::descriptor_matches_envelope(&descriptor, envelope) {
            return Err(malformed_descriptor());
        }
        let Some(JsonValue::Object(map)) = parse_json_text(&text) else {
            return Err(malformed_descriptor());
        };
        let oid = |key: &str| match map.get(key) {
            None | Some(JsonValue::Null) => Ok(None),
            Some(JsonValue::String(oid)) if valid_oid(oid) => Ok(Some(oid.clone())),
            Some(_) => Err(malformed_descriptor()),
        };
        Ok((oid("commit")?, oid("base")?))
    })();
    let closed = boundary.close();
    let commits = read?;
    closed?;
    Ok(commits)
}

fn malformed_descriptor() -> WeftonError {
    infrastructure(
        "the attached review copy names no commit it was made from",
        "review_copy_descriptor_invalid",
    )
}

/// Whether the task's binding row names a reviewed commit that is not `tip`.
fn binding_disagrees(
    recorder: &ReviewRecorder,
    task: &StoredRecord,
    envelope: &Path,
    tip: &str,
) -> Result<bool, WeftonError> {
    let project = str_of(&task.fields, "projectId");
    if project.is_empty() {
        return Ok(false);
    }
    let Some(name) = envelope.file_name().and_then(|name| name.to_str()) else {
        return Ok(false);
    };
    let store = recorder._state.project_store(&project)?;
    let id = crate::review_copy::binding::binding_id(&project, name);
    let row = store.get(crate::review_copy::binding::COLLECTION, &id)?;
    let Some(row) = row else {
        return Ok(false);
    };
    match row.fields.get("reviewed_oid") {
        None | Some(JsonValue::Null) => Ok(false),
        Some(JsonValue::String(oid)) => Ok(oid != tip),
        Some(_) => Ok(true),
    }
}

/// Run git in our repository and take its whole answer (bounded by the
/// caller through the command it runs).
fn fallback_run(
    git: &dyn GitRunPort,
    repo: &crate::review_repo::ReviewRepo,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<Vec<u8>, WeftonError> {
    let output = repo
        .run(git, args, input)
        .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
    if output.exit_code == 0 {
        Ok(output.stdout)
    } else {
        Err(truncated_unavailable("review_copy_source_unavailable"))
    }
}

/// Stream a git answer through `read`, one record at a time.
fn fallback_stream(
    git: &dyn GitRunPort,
    repo: &crate::review_repo::ReviewRepo,
    args: &[&str],
    input: Option<&[u8]>,
    read: &mut dyn FnMut(&mut dyn std::io::Read) -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    let mut failed: Option<WeftonError> = None;
    let mut slice = input.unwrap_or_default();
    let fed: Option<&mut (dyn std::io::Read + Send)> =
        input.map(|_| &mut slice as &mut (dyn std::io::Read + Send));
    repo.stream(git, args, fed, &mut |out| {
        read(out).inspect_err(|error| failed = Some(error.clone()))
    })
    .map_err(|error| {
        failed
            .clone()
            .filter(|failed| failed == &error)
            .unwrap_or_else(|| truncated_unavailable("review_copy_source_unavailable"))
    })
}

// Keep at most one byte beyond the caller's refusal threshold.
fn fallback_blob(
    git: &dyn GitRunPort,
    repo: &crate::review_repo::ReviewRepo,
    oid: &str,
    limit: u64,
) -> Result<Vec<u8>, WeftonError> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fallback_stream(git, repo, &["cat-file", "blob", oid], None, &mut |out| {
        out.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
        Ok(())
    })?;
    Ok(bytes)
}

/// An instruction file of the base commit, the version the copy holds.
struct BaseFile {
    oid: String,
}

/// The base side of an instruction path: the recorded base commit's
/// instruction files, resolved once and only when first needed. A copy
/// without a recorded base installed nothing, so its base side is empty
/// without asking git; a base that cannot be read leaves sensitive paths
/// unverifiable.
enum BaseSide {
    Unresolved(String),
    Unusable,
    Ready(BaseFiles),
}

struct BaseFiles {
    files: BTreeMap<String, BaseFile>,
}

/// A file whose size matches the base blob: the bytes decide in the next chunk.
struct Candidate {
    path: String,
    tip_sha: String,
    copy_sha256: String,
    copy_size: u64,
}

/// A file the reviewer changed, with the base blob it is diffed against.
struct ChangedGit {
    path: String,
    after: Vec<u8>,
    tip_sha: String,
    tip_size: u64,
}

struct Fallback<'a> {
    engine: std::sync::Arc<wefton_code_index::exclusions::ExclusionEngine>,
    source: &'a Path,
    git: &'a dyn GitRunPort,
    repo: &'a crate::review_repo::ReviewRepo,
    copy: &'a dyn FilesystemBoundary,
    tip: String,
    base: BaseSide,
    skipped_links: std::collections::BTreeSet<String>,
    changed: Vec<ChangedGit>,
    changed_count: usize,
    max_files: usize,
    max_lines: usize,
    candidates: Vec<Candidate>,
    seen: usize,
    stopped: Option<PatchRefusal>,
}

impl Fallback<'_> {
    fn sensitive(path: &str) -> bool {
        protects_path(path) || protects_alias(path)
    }

    /// The base side, resolved when first needed. A base that cannot be read
    /// leaves the restricted path: sensitive paths cannot be verified then,
    /// and refuse as incomplete.
    fn base(&mut self) -> Result<Option<&BaseFiles>, WeftonError> {
        if let BaseSide::Unresolved(oid) = &self.base {
            let oid = oid.clone();
            let git = self.git;
            let repo = self.repo;
            let mut run =
                |args: &[&str], input: Option<&[u8]>| instructions::run(git, repo, args, input);
            self.base = match Guarded::load(&mut run, &oid).ok().and_then(|guarded| {
                guarded
                    .projected_instructions(&mut run, &self.engine, self.source)
                    .ok()
            }) {
                Some(files) => BaseSide::Ready(BaseFiles {
                    files: files
                        .into_iter()
                        .map(|(path, (oid, _))| (path, BaseFile { oid }))
                        .collect(),
                }),
                None => BaseSide::Unusable,
            };
        }
        match &self.base {
            BaseSide::Ready(files) => Ok(Some(files)),
            BaseSide::Unusable => Ok(None),
            BaseSide::Unresolved(_) => unreachable!(),
        }
    }

    /// Note one changed file; the bytes of the first two are kept for the diff.
    fn note_changed(
        &mut self,
        path: String,
        tip_sha: String,
        tip_size: u64,
        copy_size: u64,
    ) -> Result<(), WeftonError> {
        if !safe_path(&path) {
            self.stopped = Some(PatchRefusal::PathInvalid);
            return Ok(());
        }
        if is_protected(&self.engine, self.source, &path).is_some() {
            self.stopped = Some(PatchRefusal::Secret);
            return Ok(());
        }
        self.changed_count += 1;
        if copy_size > FILE_MAX_BYTES as u64 {
            self.stop(PatchRefusal::Bytes);
            return Ok(());
        }
        if self.changed.len() >= self.max_files {
            return Ok(());
        }
        // One byte past the cap: a file that grew past it between the digest
        // and this read is refused, never taken for its cut-off head.
        let bytes = self
            .copy
            .read_bounded(Path::new(&path), FILE_MAX_BYTES.saturating_add(1))?;
        if bytes.len() > FILE_MAX_BYTES {
            self.stop(PatchRefusal::Bytes);
            return Ok(());
        }
        self.changed.push(ChangedGit {
            path,
            after: bytes,
            tip_sha,
            tip_size,
        });
        Ok(())
    }

    fn stop(&mut self, refusal: PatchRefusal) {
        if self.stopped.is_none() {
            self.stopped = Some(refusal);
        }
    }

    fn bump(&mut self) -> bool {
        self.seen += 1;
        if self.seen > FALLBACK_MAX_ENTRIES {
            self.stop(PatchRefusal::Incomplete);
            return false;
        }
        true
    }

    fn halted(&self) -> bool {
        self.stopped.is_some()
    }
}

/// One `ls-tree -r -l -z` record: mode, blob, size, path.
struct CommitRecord {
    mode: String,
    sha: String,
    size: u64,
    path: String,
}

fn parse_record(record: &[u8]) -> Option<CommitRecord> {
    let tab = record.iter().position(|byte| *byte == b'\t')?;
    let header = std::str::from_utf8(&record[..tab]).ok()?;
    let path = std::str::from_utf8(&record[tab + 1..]).ok()?.to_string();
    let mut words = header.split_ascii_whitespace();
    let (Some(mode), Some(_), Some(sha), Some(size)) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return None;
    };
    // A submodule answers `-` for its size, like everywhere.
    let size = if mode == "160000" && size == "-" {
        0
    } else {
        size.parse().ok()?
    };
    Some(CommitRecord {
        mode: mode.to_string(),
        sha: sha.to_string(),
        size,
        path,
    })
}

/// The commit scan: every entry of the base commit is compared with the copy,
/// streaming, a chunk at a time. What the commit holds but the copy lacks was
/// deleted; what differs was changed; submodules and the task report are not
/// part of a repair, as in the manifest path.
fn scan_commit(state: &mut Fallback) -> Result<(), WeftonError> {
    let git = state.git;
    let repo = state.repo;
    let tip = state.tip.clone();
    let args = vec!["ls-tree", "-r", "-z", "-l", tip.as_str(), "--"];
    fallback_stream(git, repo, &args, None, &mut |out| {
        use std::io::BufRead;
        let mut records = std::io::BufReader::new(out);
        let mut record = Vec::new();
        loop {
            if state.halted() {
                return Ok(());
            }
            record.clear();
            let count = std::io::Read::take(&mut records, 64 * 1024)
                .read_until(0, &mut record)
                .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
            if count == 0 {
                break;
            }
            if record.pop() != Some(0) {
                return Err(truncated_unavailable("review_copy_source_unavailable"));
            }
            let Some(entry) = parse_record(&record) else {
                return Err(truncated_unavailable("review_copy_source_unavailable"));
            };
            handle_record(state, &entry)?;
        }
        Ok(())
    })?;
    flush_candidates(state)?;
    Ok(())
}

fn handle_record(state: &mut Fallback, entry: &CommitRecord) -> Result<(), WeftonError> {
    if !state.bump() || excluded(&entry.path) || entry.mode == "160000" {
        return Ok(());
    }
    if Fallback::sensitive(&entry.path) {
        return sensitive_record(state, entry);
    }
    match entry.mode.as_str() {
        "120000" => link_record(state, entry),
        "100644" | "100755" => file_record(state, entry),
        _ => Err(truncated_unavailable("review_copy_source_unavailable")),
    }
}

/// What the copy holds at `path`: a file, a directory, a link with its
/// target, nothing, or something below a file or a link (which the copy walk
/// decides, since it visits the file or link itself).
enum CopyAt {
    File,
    Directory,
    Link(String),
    Missing,
    Below,
}

fn copy_stat(state: &Fallback, path: &str) -> Result<CopyAt, WeftonError> {
    let relative = Path::new(path);
    match state.copy.read_link(relative) {
        Ok(Some(target)) => {
            return Ok(CopyAt::Link(target.to_string_lossy().into_owned()));
        }
        Ok(None) => {}
        Err(_) => {
            if below_file(state, path)? {
                return Ok(CopyAt::Below);
            }
        }
    }
    match state.copy.stat(relative) {
        Ok(Some(identity)) => Ok(match identity.kind {
            EntryKind::File => CopyAt::File,
            EntryKind::Directory => CopyAt::Directory,
        }),
        Ok(None) => Ok(CopyAt::Missing),
        Err(error) => {
            if below_file(state, path)? {
                Ok(CopyAt::Below)
            } else {
                Err(error)
            }
        }
    }
}

/// Whether an ancestor of `path` is a file or a link in the copy: then the
/// path itself cannot be stated, and the copy walk (which visits the ancestor)
/// decides it instead.
fn below_file(state: &Fallback, path: &str) -> Result<bool, WeftonError> {
    let mut prefix = path;
    while let Some(end) = prefix.rfind('/') {
        prefix = &path[..end];
        let relative = Path::new(prefix);
        if state.copy.read_link(relative)?.is_some() {
            return Ok(true);
        }
        match state.copy.stat(relative)? {
            Some(identity) if identity.kind == EntryKind::File => return Ok(true),
            Some(_) => {}
            None => return Ok(false),
        }
    }
    Ok(false)
}

/// Whether the base holds instruction files below `path`: the copy omits
/// `path` then, and holds the base files below it instead.
fn below_installed(base: &BaseFiles, path: &str) -> bool {
    let prefix = format!("{path}/");
    base.files
        .range(prefix.clone()..)
        .next()
        .is_some_and(|(name, _)| name.starts_with(&prefix))
}

/// Whether `path` sits below a base instruction file: the copy omits it.
/// Only instruction files matched by name suffix (never by folder) land here
/// without being sensitive themselves.
fn below_base_file(base: &BaseFiles, path: &str) -> bool {
    path.match_indices('/')
        .any(|(end, _)| base.files.contains_key(&path[..end]))
}

/// The base's word on one path: held itself, held below it, or below a held
/// file. Without a base there is no word: the caller falls back to the
/// commit alone.
struct BaseWord {
    held: bool,
    below: bool,
    under: bool,
}

fn base_word(base: Option<&BaseFiles>, path: &str) -> Option<BaseWord> {
    base.map(|base| BaseWord {
        held: base.files.contains_key(path),
        below: below_installed(base, path),
        under: below_base_file(base, path),
    })
}

fn file_record(state: &mut Fallback, entry: &CommitRecord) -> Result<(), WeftonError> {
    let at = copy_stat(state, &entry.path)?;
    let word = base_word(state.base()?, &entry.path);
    match at {
        CopyAt::Link(_) => {
            if word.as_ref().is_some_and(|word| word.under) {
                return Ok(());
            }
            state.stop(PatchRefusal::Link);
            return Ok(());
        }
        CopyAt::Missing => {
            if word.as_ref().is_some_and(|word| word.under) {
                return Ok(());
            }
            state.stop(PatchRefusal::DeletedFile);
            return Ok(());
        }
        CopyAt::Below => return Ok(()),
        CopyAt::Directory => {
            // Below a directory at a file's path the copy walk decides, but
            // only when the base holds files below: otherwise the file is gone.
            match word {
                Some(word) if word.below => return Ok(()),
                Some(_) => state.stop(PatchRefusal::DeletedFile),
                None => state.stop(PatchRefusal::Incomplete),
            }
            return Ok(());
        }
        CopyAt::File => {
            if let Some(word) = word {
                if word.under {
                    return Ok(());
                }
                if word.below {
                    state.stop(PatchRefusal::NewFile);
                    return Ok(());
                }
            }
        }
    }
    check_mode(state, &entry.path, &entry.mode)?;
    if state.halted() {
        return Ok(());
    }
    let (copy_size, copy_sha256) = match state.copy.digest_file(
        Path::new(&entry.path),
        entry.size.max(FILE_MAX_BYTES as u64),
    ) {
        Ok(digest) => digest,
        Err(error) if error.code == ErrorCode::LimitExceeded => {
            state.stop(PatchRefusal::Bytes);
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    if copy_size != entry.size {
        return state.note_changed(entry.path.clone(), entry.sha.clone(), entry.size, copy_size);
    }
    state.candidates.push(Candidate {
        path: entry.path.clone(),
        tip_sha: entry.sha.clone(),
        copy_sha256,
        copy_size,
    });
    if state.candidates.len() >= FALLBACK_BATCH {
        flush_candidates(state)?;
    }
    Ok(())
}

/// The copy's executable bit against the commit's: files are 0o600, programs
/// 0o700, installed instruction files 0o400. Hosts without modes skip this.
fn check_mode(state: &mut Fallback, path: &str, mode: &str) -> Result<(), WeftonError> {
    let identity = match state.copy.stat(Path::new(path))? {
        Some(identity) => identity,
        None => return Ok(()),
    };
    let expected = if mode == "100755" { 0o700 } else { 0o600 };
    match state.copy.file_mode(Path::new(path), &identity) {
        Ok(now) if now & 0o777 != expected => state.stop(PatchRefusal::Mode),
        Ok(_) => {}
        Err(error) if error.code == ErrorCode::Unsupported => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

/// The queued equal-size files, compared against their base blobs in one batch.
fn flush_candidates(state: &mut Fallback) -> Result<(), WeftonError> {
    while !state.candidates.is_empty() && !state.halted() {
        let chunk: Vec<Candidate> = state
            .candidates
            .drain(..state.candidates.len().min(FALLBACK_BATCH))
            .collect();
        let mut request = Vec::new();
        for candidate in &chunk {
            request.extend_from_slice(candidate.tip_sha.as_bytes());
            request.push(b'\n');
        }
        let git = state.git;
        let repo = state.repo;
        let mut index = 0;
        fallback_stream(
            git,
            repo,
            &["cat-file", "--batch", "--buffer"],
            Some(&request),
            &mut |out| {
                use sha2::Digest;
                let mut blobs = std::io::BufReader::with_capacity(64 * 1024, out);
                let mut header = Vec::new();
                let mut block = vec![0_u8; 64 * 1024];
                while index < chunk.len() && !state.halted() {
                    let candidate = &chunk[index];
                    index += 1;
                    header.clear();
                    crate::review_repo::read_blob_header(&mut blobs, &mut header)
                        .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
                    let expected = format!("{} blob {}\n", candidate.tip_sha, candidate.copy_size);
                    if header != expected.as_bytes() {
                        return Err(truncated_unavailable("review_copy_source_unavailable"));
                    }
                    let mut hash = sha2::Sha256::new();
                    let mut left = candidate.copy_size;
                    while left > 0 {
                        let most = left.min(block.len() as u64) as usize;
                        let count = std::io::Read::read(&mut blobs, &mut block[..most])
                            .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
                        if count == 0 {
                            return Err(truncated_unavailable("review_copy_source_unavailable"));
                        }
                        left -= count as u64;
                        hash.update(&block[..count]);
                    }
                    let mut end = [0_u8; 1];
                    std::io::Read::read_exact(&mut blobs, &mut end)
                        .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
                    if end != *b"\n" {
                        return Err(truncated_unavailable("review_copy_source_unavailable"));
                    }
                    let sha256: String = hash
                        .finalize()
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect();
                    if sha256 != candidate.copy_sha256 {
                        state.note_changed(
                            candidate.path.clone(),
                            candidate.tip_sha.clone(),
                            candidate.copy_size,
                            candidate.copy_size,
                        )?;
                    }
                }
                Ok(())
            },
        )?;
    }
    Ok(())
}

fn link_record(state: &mut Fallback, entry: &CommitRecord) -> Result<(), WeftonError> {
    let at = copy_stat(state, &entry.path)?;
    let word = base_word(state.base()?, &entry.path);
    if let CopyAt::Link(target) = &at {
        match &word {
            // An installed file replaced by a link, or an added link where
            // installed files below make the path wanted.
            Some(word) if word.held || word.below => {
                state.stop(PatchRefusal::Link);
                return Ok(());
            }
            // Omitted and unwanted: added content stays in the copy.
            Some(word) if word.under => return Ok(()),
            _ => return verify_link(state, entry, target),
        }
    }
    match at {
        CopyAt::Link(_) => unreachable!(),
        CopyAt::Below => Ok(()),
        CopyAt::Missing if state.skipped_links.contains(&entry.path) => Ok(()),
        CopyAt::Missing => {
            if word.as_ref().is_some_and(|word| word.under) {
                return Ok(());
            }
            state.stop(PatchRefusal::DeletedFile);
            Ok(())
        }
        CopyAt::Directory if state.skipped_links.contains(&entry.path) => {
            // Below, the copy walk decides: installed paths verify, added refuse.
            Ok(())
        }
        CopyAt::Directory => match word {
            Some(word) if word.below => Ok(()),
            Some(_) => {
                state.stop(PatchRefusal::DeletedFile);
                Ok(())
            }
            None => {
                state.stop(PatchRefusal::Incomplete);
                Ok(())
            }
        },
        CopyAt::File => match word {
            Some(word) if word.under => Ok(()),
            Some(word) if word.below => {
                state.stop(PatchRefusal::NewFile);
                Ok(())
            }
            _ => {
                state.stop(PatchRefusal::Link);
                Ok(())
            }
        },
    }
}

/// A link the copy holds against the commit's: the same target is untouched;
/// a rebased one must rebase to exactly what the copy holds.
fn verify_link(
    state: &mut Fallback,
    entry: &CommitRecord,
    target: &str,
) -> Result<(), WeftonError> {
    let blob = fallback_blob(state.git, state.repo, &entry.sha, FALLBACK_LINK_MAX)?;
    if blob.len() as u64 > FALLBACK_LINK_MAX {
        return Err(truncated_unavailable("review_copy_source_unavailable"));
    }
    let stored = String::from_utf8(blob)
        .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
    if stored == *target {
        return Ok(());
    }
    let link_dir = match entry.path.rfind('/') {
        Some(index) => entry.path[..index].to_string(),
        None => String::new(),
    };
    match resolve_through_git(state, &link_dir, &stored)? {
        Some(expected) if expected == *target => Ok(()),
        _ => {
            state.stop(PatchRefusal::Link);
            Ok(())
        }
    }
}

/// What the copy resolves a commit link to, recomputed through git: the same
/// walk the copy makes, with the commit's tree answering instead of sets.
fn resolve_through_git(
    state: &Fallback,
    link_dir: &str,
    target: &str,
) -> Result<Option<String>, WeftonError> {
    let source = state.repo.dir().to_string_lossy().into_owned();
    let resolve = |parent: &str, path: &str| -> Result<Option<String>, WeftonError> {
        let Some((candidate, crossed)) = crate::review_copy::fs_walk::resolve_link_target(
            Path::new(&source),
            parent,
            Path::new(path),
        ) else {
            return Ok(None);
        };
        for dir in crossed {
            if !matches!(
                exact_mode(state, &dir)?.as_deref(),
                Some("040000" | "160000")
            ) {
                return Ok(None);
            }
        }
        Ok(Some(candidate))
    };
    let mut candidate = resolve(link_dir, target)?;
    for _ in 0..crate::review_copy::MAX_SYMLINK_HOPS {
        let Some(next) = candidate.clone() else {
            return Ok(None);
        };
        if next.split('/').any(|part| part == ".git") {
            return Ok(None);
        }
        // A link on the way (the path itself, or one of its parents) resolves first.
        let mut advanced = false;
        let parts: Vec<&str> = next.split('/').collect();
        for end in 1..=parts.len() {
            let prefix = parts[..end].join("/");
            let Some(mode) = exact_mode(state, &prefix)? else {
                return Ok(None);
            };
            if mode == "120000" {
                let sha = exact_sha(state, &prefix)?;
                let blob = fallback_blob(state.git, state.repo, &sha, FALLBACK_LINK_MAX)?;
                if blob.len() as u64 > FALLBACK_LINK_MAX {
                    return Ok(None);
                }
                let hop = String::from_utf8(blob)
                    .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
                let rest = parts[end..].join("/");
                let parent = match prefix.rfind('/') {
                    Some(index) => prefix[..index].to_string(),
                    None => String::new(),
                };
                let resolved = resolve(&parent, &hop)?;
                candidate = match (resolved, rest.is_empty()) {
                    (Some(resolved), true) => Some(resolved),
                    (Some(resolved), false) => Some(format!("{resolved}/{rest}")),
                    (None, _) => None,
                };
                advanced = true;
                break;
            }
            if mode == "040000" || end == parts.len() {
                continue;
            }
            // A file above the last part: nothing below it resolves.
            if end < parts.len() {
                return Ok(None);
            }
        }
        if !advanced {
            let Some(mode) = exact_mode(state, &next)? else {
                return Ok(None);
            };
            if mode == "120000" {
                continue;
            }
            if mode == "040000" || mode == "100644" || mode == "100755" || mode == "160000" {
                return Ok(Some(crate::review_copy::fs_walk::rebase_target(
                    &next, link_dir,
                )));
            }
            return Ok(None);
        }
    }
    Ok(None)
}

/// The mode of one commit path, or nothing when it has none.
fn exact_mode(state: &Fallback, path: &str) -> Result<Option<String>, WeftonError> {
    exact_entry(state, path).map(|entry| entry.map(|(mode, _)| mode))
}

fn exact_sha(state: &Fallback, path: &str) -> Result<String, WeftonError> {
    exact_entry(state, path)?
        .map(|(_, sha)| sha)
        .ok_or_else(|| truncated_unavailable("review_copy_source_unavailable"))
}

fn exact_entry(state: &Fallback, path: &str) -> Result<Option<(String, String)>, WeftonError> {
    // Literal: glob characters in the name must not widen the match.
    // NUL-terminated: a name with a line break parses exactly.
    let literal = format!(":(top,literal){path}");
    let out = fallback_run(
        state.git,
        state.repo,
        &["ls-tree", "-z", &state.tip, "--", &literal],
        None,
    )?;
    let only = |out: Vec<u8>| -> Result<Vec<u8>, WeftonError> {
        let mut records: Vec<&[u8]> = out.split(|byte| *byte == 0).collect();
        if records.last().is_some_and(|record| record.is_empty()) {
            records.pop();
        }
        if records.len() > 1 {
            return Err(truncated_unavailable("review_copy_source_unavailable"));
        }
        Ok(records.first().map_or(Vec::new(), |record| record.to_vec()))
    };
    let record = only(out)?;
    if record.is_empty() {
        // A directory answers nothing here: ask for the tree itself.
        let out = fallback_run(
            state.git,
            state.repo,
            &["ls-tree", "-z", "-d", &state.tip, "--", &literal],
            None,
        )?;
        let record = only(out)?;
        if record.is_empty() {
            return Ok(None);
        }
        let tab = record
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or_else(|| truncated_unavailable("review_copy_source_unavailable"))?;
        let header = std::str::from_utf8(&record[..tab])
            .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
        let mut words = header.split_ascii_whitespace();
        let (Some(mode), Some(kind)) = (words.next(), words.next()) else {
            return Err(truncated_unavailable("review_copy_source_unavailable"));
        };
        if mode != "040000" || kind != "tree" {
            return Err(truncated_unavailable("review_copy_source_unavailable"));
        }
        return Ok(Some(("040000".to_string(), String::new())));
    }
    let tab = record
        .iter()
        .position(|byte| *byte == b'\t')
        .ok_or_else(|| truncated_unavailable("review_copy_source_unavailable"))?;
    let header = std::str::from_utf8(&record[..tab])
        .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
    let mut words = header.split_ascii_whitespace();
    let (Some(mode), Some(_), Some(sha)) = (words.next(), words.next(), words.next()) else {
        return Err(truncated_unavailable("review_copy_source_unavailable"));
    };
    if mode.len() != 6
        || !mode.bytes().all(|byte| matches!(byte, b'0'..=b'7'))
        || !matches!(sha.len(), 40 | 64)
        || !sha.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(truncated_unavailable("review_copy_source_unavailable"));
    }
    Ok(Some((mode.to_string(), sha.to_string())))
}

/// A commit entry at an instruction path. The copy holds the base's version of
/// these, not the worker's, so they verify against the base commit. Without a
/// base they cannot be verified and refuse as incomplete.
fn sensitive_record(state: &mut Fallback, entry: &CommitRecord) -> Result<(), WeftonError> {
    let at = copy_stat(state, &entry.path)?;
    let word = match base_word(state.base()?, &entry.path) {
        Some(word) => word,
        None => {
            state.stop(PatchRefusal::Incomplete);
            return Ok(());
        }
    };
    // A parent such as `.github` is guarded as a link, but an ordinary
    // file there is not an instruction file. Compare it with the worker's
    // commit unless the base actually installed an instruction there or
    // below it.
    if matches!(entry.mode.as_str(), "100644" | "100755")
        && !protects_path(&entry.path)
        && !word.held
        && !word.below
    {
        return file_record(state, entry);
    }
    if let CopyAt::Link(_) = at {
        if word.held || word.below {
            state.stop(PatchRefusal::Link);
        }
        return Ok(());
    }
    match at {
        CopyAt::Link(_) => unreachable!(),
        CopyAt::Below => {}
        CopyAt::Missing => {
            if word.held {
                state.stop(PatchRefusal::DeletedFile);
            }
        }
        CopyAt::Directory => {
            if word.held {
                state.stop(PatchRefusal::DeletedFile);
            }
            // Otherwise below decides: installed paths verify, added ones
            // count only where installed files below make them wanted.
        }
        CopyAt::File => {
            if word.held {
                let oid = state
                    .base()?
                    .and_then(|base| base.files.get(&entry.path))
                    .map(|file| file.oid.clone())
                    .ok_or_else(|| truncated_unavailable("review_copy_source_unavailable"))?;
                return verify_base_file(state, &entry.path, &oid);
            }
            if word.below {
                state.stop(PatchRefusal::NewFile);
            }
        }
    }
    Ok(())
}

/// The copy's instruction file against the base blob it was installed from.
fn verify_base_file(state: &mut Fallback, path: &str, oid: &str) -> Result<(), WeftonError> {
    let blob = fallback_blob(state.git, state.repo, oid, FALLBACK_BASE_FILE_MAX as u64)?;
    if blob.len() > FALLBACK_BASE_FILE_MAX {
        state.stop(PatchRefusal::BaseMismatch);
        return Ok(());
    }
    // One byte past the cap: a file cut short by the bounded read is
    // refused, never taken for equal.
    let held = match state
        .copy
        .read_bounded(Path::new(path), FALLBACK_BASE_FILE_MAX.saturating_add(1))
    {
        Ok(held) => held,
        Err(error) if error.code == ErrorCode::LimitExceeded => {
            state.stop(PatchRefusal::BaseMismatch);
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    if held.len() > FALLBACK_BASE_FILE_MAX {
        state.stop(PatchRefusal::BaseMismatch);
        return Ok(());
    }
    if held != blob {
        state.stop(PatchRefusal::BaseMismatch);
        return Ok(());
    }
    let identity = match state.copy.stat(Path::new(path))? {
        Some(identity) => identity,
        None => {
            state.stop(PatchRefusal::DeletedFile);
            return Ok(());
        }
    };
    match state.copy.file_mode(Path::new(path), &identity) {
        Ok(now) if now & 0o777 != 0o400 => state.stop(PatchRefusal::Mode),
        Ok(_) => {}
        Err(error) if error.code == ErrorCode::Unsupported => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

/// The copy walk: every file and link of the copy that the commit does not
/// hold was added. Paths the commit holds were decided by the commit scan.
/// Streaming, directories sorted so the verdict does not depend on the disk.
fn scan_copy(state: &mut Fallback) -> Result<(), WeftonError> {
    let mut stack = vec![String::new()];
    let mut batch: Vec<(String, bool)> = Vec::new();
    let mut names_left = 64 * 1024 * 1024;
    while let Some(dir) = stack.pop() {
        if state.halted() {
            return Ok(());
        }
        let mut listed = match state.copy.list_entries_bounded(
            Path::new(&dir),
            FALLBACK_MAX_ENTRIES - state.seen,
            names_left,
        ) {
            Ok(entries) => entries,
            Err(error) if error.code == ErrorCode::LimitExceeded => {
                state.stop(PatchRefusal::Incomplete);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        state.seen += listed.len();
        listed.sort_by(|left, right| left.name.cmp(&right.name));
        for entry in listed {
            names_left -= entry.name.as_os_str().as_encoded_bytes().len();
            let name = entry.name.to_str();
            let name = match name.filter(|name| {
                !name.is_empty() && !name.contains('/') && *name != "." && *name != ".."
            }) {
                Some(name) => name,
                None => {
                    state.stop(PatchRefusal::PathInvalid);
                    return Ok(());
                }
            };
            let child = if dir.is_empty() {
                name.to_string()
            } else {
                format!("{dir}/{name}")
            };
            match entry.kind {
                wefton_state_ports::filesystem::ListedKind::Directory => {
                    stack.push(child);
                }
                wefton_state_ports::filesystem::ListedKind::File => {
                    if excluded(&child) {
                        continue;
                    }
                    batch.push((child, false));
                }
                wefton_state_ports::filesystem::ListedKind::Symlink => {
                    if excluded(&child) {
                        continue;
                    }
                    batch.push((child, true));
                }
                wefton_state_ports::filesystem::ListedKind::Other => {
                    // Decided like a file against the commit: new paths stay
                    // in the copy, a special file where the commit has a
                    // folder refuses.
                    if excluded(&child) {
                        continue;
                    }
                    batch.push((child, false));
                }
            }
            if batch.len() >= FALLBACK_BATCH {
                flush_batch(state, &mut batch)?;
                if state.halted() {
                    return Ok(());
                }
            }
        }
    }
    flush_batch(state, &mut batch)?;
    Ok(())
}

/// One chunk of copy paths against the commit: missing or below a file means
/// added, a submodule or a held path means decided elsewhere.
fn flush_batch(state: &mut Fallback, batch: &mut Vec<(String, bool)>) -> Result<(), WeftonError> {
    if batch.is_empty() || state.halted() {
        batch.clear();
        return Ok(());
    }
    let chunk: Vec<(String, bool)> = std::mem::take(batch);
    // NUL-delimited questions (`-z`, which old git also knows), line-framed
    // answers (no `-Z`: old git has none). The answers stay positional, one
    // record per question in request order, but a `missing` answer echoes
    // the request, so a name with a line break would break a naive split:
    // each answer is matched against its own question instead. A found
    // answer starts with an id plus a blank, a missing echo starts with
    // the tip plus a colon, so the two can never be confused.
    let mut request = Vec::new();
    for (path, _) in &chunk {
        request.extend_from_slice(state.tip.as_bytes());
        request.push(b':');
        request.extend_from_slice(path.as_bytes());
        request.push(0);
    }
    let out = fallback_run(
        state.git,
        state.repo,
        &["cat-file", "--batch-check", "-z"],
        Some(&request),
    )?;
    let mut rest = out.as_slice();
    for (path, is_link) in &chunk {
        if state.halted() {
            return Ok(());
        }
        let mut echo = state.tip.clone();
        echo.push(':');
        echo.push_str(path);
        echo.push_str(" missing\n");
        if let Some(after) = rest.strip_prefix(echo.as_bytes()) {
            rest = after;
            added_path(state, path, *is_link)?;
            continue;
        }
        // Either `<object> <kind> <size>` with a resolved object id, or the
        // echoed request plus `missing`: the kind is never a word of the name.
        let Some(end) = rest.iter().position(|byte| *byte == b'\n') else {
            return Err(truncated_unavailable("review_copy_source_unavailable"));
        };
        let (line, after) = rest.split_at(end);
        rest = &after[1..];
        let record = std::str::from_utf8(line)
            .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
        if record.ends_with(" missing") {
            return Err(truncated_unavailable("review_copy_source_unavailable"));
        }
        let mut words = record.split_ascii_whitespace();
        let (Some(object), Some(kind), Some(_), None) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            return Err(truncated_unavailable("review_copy_source_unavailable"));
        };
        if object.len() != state.tip.len() || !object.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(truncated_unavailable("review_copy_source_unavailable"));
        }
        match kind {
            // A file where the commit has a folder.
            "tree" => tree_path(state, path, *is_link)?,
            // Decided by the commit scan.
            "blob" | "commit" => {}
            _ => return Err(truncated_unavailable("review_copy_source_unavailable")),
        }
    }
    if !rest.is_empty() {
        return Err(truncated_unavailable("review_copy_source_unavailable"));
    }
    Ok(())
}

/// A copy path the commit does not hold: an installed base file verifies
/// against the base; anything added counts only where installed files below
/// make the path wanted, and stays in the copy otherwise.
fn added_path(state: &mut Fallback, path: &str, is_link: bool) -> Result<(), WeftonError> {
    let word = match base_word(state.base()?, path) {
        Some(word) => word,
        None if Fallback::sensitive(path) => {
            state.stop(PatchRefusal::Incomplete);
            return Ok(());
        }
        None => {
            return Ok(());
        }
    };
    if word.held {
        if is_link {
            state.stop(PatchRefusal::Link);
            return Ok(());
        }
        let oid = state
            .base()?
            .and_then(|base| base.files.get(path))
            .map(|file| file.oid.clone())
            .ok_or_else(|| truncated_unavailable("review_copy_source_unavailable"))?;
        return verify_base_file(state, path, &oid);
    }
    if word.below {
        if is_link {
            state.stop(PatchRefusal::Link);
        } else {
            state.stop(PatchRefusal::NewFile);
        }
    }
    Ok(())
}

/// A copy path where the commit has a folder: added, unless below a held
/// file (then it was never wanted) or sensitive without a base to ask.
fn tree_path(state: &mut Fallback, path: &str, is_link: bool) -> Result<(), WeftonError> {
    let word = match base_word(state.base()?, path) {
        Some(word) => word,
        None if Fallback::sensitive(path) => {
            state.stop(PatchRefusal::Incomplete);
            return Ok(());
        }
        None => {
            if is_link {
                state.stop(PatchRefusal::Link);
            } else {
                state.stop(PatchRefusal::NewFile);
            }
            return Ok(());
        }
    };
    if word.under {
        return Ok(());
    }
    if word.held {
        if is_link {
            state.stop(PatchRefusal::Link);
            return Ok(());
        }
        let oid = state
            .base()?
            .and_then(|base| base.files.get(path))
            .map(|file| file.oid.clone())
            .ok_or_else(|| truncated_unavailable("review_copy_source_unavailable"))?;
        return verify_base_file(state, path, &oid);
    }
    if word.below || !Fallback::sensitive(path) {
        if is_link {
            state.stop(PatchRefusal::Link);
        } else {
            state.stop(PatchRefusal::NewFile);
        }
        return Ok(());
    }
    Ok(())
}

/// Installed base files the commit does not hold are visited by neither scan
/// when the reviewer removed them: every held file must still be there.
fn check_installed(state: &mut Fallback) -> Result<(), WeftonError> {
    let held: Vec<String> = match state.base()? {
        Some(base) => base.files.keys().cloned().collect(),
        None => return Ok(()),
    };
    for path in held {
        if state.halted() {
            return Ok(());
        }
        // The installed file must stand as a file: an emptied folder, a
        // path below a file, or a link where it was is refused, never
        // taken for equal.
        match copy_stat(state, &path)? {
            CopyAt::Missing | CopyAt::Directory | CopyAt::Below => {
                state.stop(PatchRefusal::DeletedFile);
                return Ok(());
            }
            CopyAt::Link(_) => {
                state.stop(PatchRefusal::Link);
                return Ok(());
            }
            CopyAt::File => {}
        }
    }
    Ok(())
}

fn export_oversized(
    recorder: &ReviewRecorder,
    task: &StoredRecord,
    copy: &crate::review_copy::ReviewCopy,
    manifest: &BaseManifest,
    root: &Path,
    (windows, max_files, max_lines): (bool, usize, usize),
) -> Result<Export, WeftonError> {
    let Some(git) = recorder._copies._git.clone() else {
        return Ok(Export::Refused(PatchRefusal::Incomplete));
    };
    let fs = recorder._state.filesystem();
    let (tip, base) = descriptor_commits(fs, root)?;
    let Some(tip) = tip else {
        return Ok(Export::Refused(PatchRefusal::Incomplete));
    };
    if binding_disagrees(recorder, task, root, &tip)? {
        return Err(infrastructure(
            "the attached review copy names a commit its binding does not",
            "review_copy_commit_mismatch",
        ));
    }
    let base = match base {
        Some(oid) => BaseSide::Unresolved(oid),
        None => BaseSide::Ready(BaseFiles {
            files: BTreeMap::new(),
        }),
    };
    let boundary = open_directory(fs, &copy.dir)?;
    // Skipped links arrive two ways: the copy's own `leftOutLinks`
    // (`rel\0target`) and the attached `skippedSymlinks` (bare rels).
    let skipped_links: std::collections::BTreeSet<String> = copy
        .left_out
        .iter()
        .filter_map(|entry| entry.split('\0').next().map(str::to_string))
        .chain(copy.skipped_symlinks.iter().cloned())
        .collect();
    let scanned = (|| {
        // Beside the envelope, never in it: the envelope stays frozen.
        let data = recorder._state.filesystem().bound_data_root()?;
        let trust = crate::review_repo::ScopedReviewRepo::create_with_git(
            git.as_ref(),
            recorder._state.filesystem(),
            &data,
            &manifest.source,
        )?;
        let mut state = Fallback {
            engine: crate::review_assign::instruction_files::policy_for(&data)?,
            source: &manifest.source,
            git: git.as_ref(),
            repo: trust.repo(),
            copy: boundary.as_ref(),
            tip,
            base,
            skipped_links,
            changed: Vec::new(),
            changed_count: 0,
            max_files,
            max_lines,
            candidates: Vec::new(),
            seen: 0,
            stopped: None,
        };
        scan_commit(&mut state)?;
        if state.halted() {
            return Ok((None, state.stopped));
        }
        state.seen = 0;
        scan_copy(&mut state)?;
        if state.halted() {
            return Ok((None, state.stopped));
        }
        check_installed(&mut state)?;
        if state.halted() {
            return Ok((None, state.stopped));
        }
        if windows && state.changed_count > 0 {
            return Ok((Some(Export::Refused(PatchRefusal::Windows)), None));
        }
        diff_changed(&state).map(|export| (Some(export), None))
    })();
    let closed = boundary.close();
    let (scanned, stopped) = scanned?;
    closed?;
    match scanned {
        Some(export) => Ok(export),
        None => Ok(Export::Refused(stopped.unwrap_or(PatchRefusal::Incomplete))),
    }
}

/// The changed files diffed against their base blobs.
fn diff_changed(state: &Fallback) -> Result<Export, WeftonError> {
    if state.changed_count > state.max_files {
        return Ok(Export::Refused(PatchRefusal::Files));
    }
    if state.changed_count == 0 {
        return Ok(Export::Unchanged);
    }
    for changed in &state.changed {
        if changed.after.len() > FILE_MAX_BYTES || changed.tip_size > FILE_MAX_BYTES as u64 {
            return Ok(Export::Refused(PatchRefusal::Bytes));
        }
        if changed.after.contains(&0) || std::str::from_utf8(&changed.after).is_err() {
            return Ok(Export::Refused(PatchRefusal::Binary));
        }
    }
    let mut diff = String::new();
    let mut files = Vec::new();
    let mut total = 0;
    for changed in &state.changed {
        let before = fallback_blob(state.git, state.repo, &changed.tip_sha, changed.tip_size)?;
        if before.len() as u64 != changed.tip_size {
            return Err(truncated_unavailable("review_copy_source_unavailable"));
        }
        if before.contains(&0) {
            return Ok(Export::Refused(PatchRefusal::Binary));
        }
        let Ok(before_text) = std::str::from_utf8(&before) else {
            return Ok(Export::Refused(PatchRefusal::Binary));
        };
        let after_text = std::str::from_utf8(&changed.after)
            .map_err(|_| truncated_unavailable("review_copy_source_unavailable"))?;
        let Some(file) = unified_diff(&changed.path, before_text, after_text, state.max_lines + 1)
        else {
            return Ok(Export::Refused(PatchRefusal::Lines));
        };
        total += file.budget_lines(&changed.path);
        diff.push_str(&file.text);
        files.push(RepairFile {
            path: changed.path.clone(),
            before_sha256: sha256_hex(&before),
            after_sha256: sha256_hex(&changed.after),
            changed_lines: file.changed_lines,
        });
    }
    if total > state.max_lines {
        return Ok(Export::Refused(PatchRefusal::Lines));
    }
    if diff.len() > patch_max_bytes() {
        return Ok(Export::Refused(PatchRefusal::Bytes));
    }
    Ok(Export::Repair(Repair {
        policy: state.engine.policy_fingerprint().into(),
        diff_sha256: sha256_hex(diff.as_bytes()),
        diff,
        files,
        changed_lines: total,
    }))
}

#[cfg(test)]
mod windows_repair_tests {
    use super::{WINDOWS_REPAIR_REFUSAL, refusal_from, refusal_text};
    use crate::review_record::PatchRefusal;

    #[test]
    fn a_windows_repair_refusal_keeps_its_message_on_replay() {
        assert_eq!(refusal_text(&PatchRefusal::Windows), WINDOWS_REPAIR_REFUSAL);
        assert_eq!(
            refusal_from(WINDOWS_REPAIR_REFUSAL),
            Some(PatchRefusal::Windows)
        );
    }
}

#[cfg(test)]
mod review_git_argv_tests {
    use super::*;
    use std::sync::Mutex;

    struct Capture {
        argv: Mutex<Vec<Vec<String>>>,
    }

    impl GitRunPort for Capture {
        fn run_git(
            &self,
            _cwd: &Path,
            args: &[String],
            _env: &wefton_contracts::child_env::ChildEnvironment,
            _stdin: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            self.argv.lock().expect("argv").push(args.to_vec());
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout: if args.contains(&"blob".to_owned()) {
                    vec![1; 8192]
                } else {
                    Vec::new()
                },
                stderr: Vec::new(),
            })
        }
    }

    #[test]
    fn repair_retains_only_one_byte_past_a_link_limit() {
        let git = Capture {
            argv: Mutex::new(Vec::new()),
        };
        let repo = crate::review_repo::ReviewRepo::test_repo();
        let data = fallback_blob(&git, &repo, "abc", FALLBACK_LINK_MAX).unwrap();
        assert_eq!(data.len() as u64, FALLBACK_LINK_MAX + 1);
    }

    /// Table row: the repair fallback's git commands go through the one
    /// function (the base commit is read without replace refs).
    #[test]
    fn review_git_argv_of_fallback_run_and_stream() {
        let git = Capture {
            argv: Mutex::new(Vec::new()),
        };
        let repo = crate::review_repo::ReviewRepo::test_repo();
        fallback_run(&git, &repo, &["cat-file", "blob", "abc"], None).expect("run");
        fallback_stream(&git, &repo, &["ls-tree", "-r", "HEAD"], None, &mut |_| {
            Ok(())
        })
        .expect("stream");
        let argv = git.argv.lock().expect("argv");
        assert_eq!(argv.len(), 2);
        for command in argv.iter() {
            assert_eq!(command[0], "--no-replace-objects", "{command:?}");
            assert!(
                command
                    .windows(2)
                    .any(|pair| pair[0] == "-c" && pair[1] == "core.fsmonitor=false"),
                "{command:?}"
            );
            assert!(
                !command.contains(&"--ignore-submodules=none".to_string()),
                "{command:?}"
            );
        }
    }
}
