use std::collections::BTreeMap;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonNumber;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::EntryIdentity;
use wefton_state_ports::filesystem::EntryKind;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::StatePorts;
use wefton_state_ports::store::StoredRecord;

fn omit_parts(parts: Option<&mut JsonValue>) {
    if let Some(JsonValue::Object(parts)) = parts {
        for part in parts.values_mut() {
            if let JsonValue::Object(part) = part
                && let Some(JsonValue::Object(evidence)) = part.get_mut("repairEvidence")
                && let Some(JsonValue::Object(repair)) = evidence.get_mut("repair")
            {
                repair.remove("diff");
            }
        }
    }
}

/// Summaries and mutation receipts have no current projection. Keep
/// review ids, file names and digests. The repair API checks the original
/// edit's fingerprint when the caller actually requests its bytes.
pub fn omit_cached_patches(fields: &mut BTreeMap<String, JsonValue>) {
    fields.remove("diffText");
    omit_parts(fields.get_mut("reviewPartVerdicts"));
    if let Some(JsonValue::Array(reviews)) = fields.get_mut("reviews") {
        for review in reviews {
            if let JsonValue::Object(review) = review {
                if let Some(JsonValue::Object(repair)) = review.get_mut("repair") {
                    repair.remove("diff");
                }
                omit_parts(review.get_mut("partEvidence"));
            }
        }
    }
}

/// Validate the stored excerpt at the prompt boundary, including for a
/// retained session that can outlive a change to the protected list.
pub fn require_prompt_policy(
    state: &dyn StatePorts,
    task: &BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    use crate::review_assign::instruction_files::{POLICY, require_policy};
    require_policy(
        &state.filesystem().bound_data_root()?,
        crate::review_assign::lifecycle::string(task, POLICY),
    )
}

pub mod archive_copy;
pub mod instructions;
#[cfg(any(target_os = "linux", windows))]
mod restart;
#[cfg(any(target_os = "linux", windows))]
pub use restart::{
    finish_review_copy_turn, prepare_review_copy_turn, project_task_view, review_round_preview,
};
#[cfg(any(target_os = "linux", windows))]
mod scratch;
#[cfg(target_os = "linux")]
pub use scratch::prepare_linux_review_scratch;
#[cfg(windows)]
mod windows_run;
pub(crate) use archive_copy::create_copy_at;
pub(crate) use manifest_json::parse as parse_json_text;
#[cfg(windows)]
pub use windows_run::{WindowsReviewRun, reserve_windows_review_launch};
pub(crate) mod base_manifest;
pub(crate) mod binding;
pub(crate) mod fs_walk;
mod manifest_json;

use binding::{
    audit_copy, empty_copy, owner_store, parse_stored_copy, stage_audit, task_timestamp,
};
use fs_walk::{descriptor_matches_envelope, parse_descriptor};

pub(crate) const REVIEW_COPY_DIRNAME: &str = "review-copies";
pub(crate) const NATIVE_REVIEW_COPY_PREFIX: &str = "isolated-review-native-";
pub(crate) const REVIEW_COPY_RETAINED_DIRNAME: &str = "review-copies-retained";
pub(crate) const DESCRIPTOR_NAME: &str = "isolation.json";
pub(crate) const MAX_SYMLINK_HOPS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyRemovalReason {
    Verdict,
    Failure,
    Cancel,
    Retire,
    Timeout,
    Reassigned,
    StaleSweep,
}

/// Paths a copy left out; a review copy also keeps each path's true kind.
pub(crate) type WithheldPaths = Vec<(String, Option<wefton_contracts::review_wait::HiddenKind>)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateCopyRequest {
    pub data_dir: std::path::PathBuf,
    pub worktree: std::path::PathBuf,
    pub task_id: String,
    pub reviewer_agent_id: String,
    pub report_revision: u64,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewCopy {
    pub dir: std::path::PathBuf,
    pub tmp_dir: std::path::PathBuf,
    pub root_dir: std::path::PathBuf,
    pub isolation: crate::review_isolation::ReviewIsolation,
    pub created_at: std::time::SystemTime,
    pub skipped_symlinks: Vec<String>,
    /// The same links with their targets (`name\0target`), for the review request.
    pub left_out: Vec<String>,
    /// Tracked files the copy left out, with the true kind of each and the true counts. Unknown for a re-read copy.
    pub omitted: Option<wefton_contracts::review_wait::HiddenFact>,
    pub copied_bytes: u64,
    pub reviewer_agent_id: String,
    pub report_revision: u64,
    pub patch_base: Option<PatchBase>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchBase {
    pub review_id: String,
    pub round: u32,
    pub artifact_id: Option<String>,
    pub snapshot_ref: String,
    pub scope_paths: Vec<String>,
    pub author_agent_id: String,
    pub copy_modes: std::collections::BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyRemoval {
    pub removed: bool,
    pub retained: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepRequest {
    pub data_dir: std::path::PathBuf,
    pub max_age_ms: u64,
    pub now: std::time::SystemTime,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepResult {
    pub removed: Vec<std::path::PathBuf>,
    pub retained: Vec<std::path::PathBuf>,
    pub skipped: Vec<std::path::PathBuf>,
    pub truncated: bool,
}

#[derive(Clone)]
pub struct ReviewCopies {
    pub(crate) _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) _project_id: String,
    pub(crate) _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    pub(crate) _git: Option<std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>>,
    #[cfg(windows)]
    pub(crate) candidate_opener: Option<archive_copy::WindowsCandidateOpener>,
}

impl ReviewCopies {
    pub fn with_git(
        mut self,
        git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    ) -> Self {
        self._git = Some(git);
        self
    }

    /// Whose repository a git call in `seat` runs for: the seat plus the
    /// project record it verifies against; a row that names no repository keeps
    /// the old no-record road, plain git in the seat's folder.
    // gitrepo-reviewed: seat_repo
    pub(crate) fn seat_repo(&self, seat: &std::path::Path) -> wefton_foundation::git_repo::GitRepo {
        let row = self
            ._state
            .store()
            .get("projects", &self._project_id)
            .ok()
            .flatten();
        let repo = row.as_ref().and_then(|row| match row.fields.get("repo") {
            Some(JsonValue::String(repo)) if std::path::Path::new(repo).is_absolute() => {
                Some(std::path::PathBuf::from(repo))
            }
            _ => None,
        });
        let verified = row
            .as_ref()
            .and_then(|row| wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields));
        match repo {
            Some(repo) => {
                let whose = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
                    seat, verified, &repo,
                );
                match row.as_ref() {
                    Some(row) => wefton_messages::task_lifecycle::with_project_repair(
                        whose,
                        self._state.store(),
                        row,
                        &repo,
                    ),
                    None => whose,
                }
            }
            None => wefton_foundation::git_repo::GitRepo::wefton_made(),
        }
    }
}

#[cfg(windows)]
impl ReviewCopies {
    pub fn with_windows_candidate_opener(
        mut self,
        opener: archive_copy::WindowsCandidateOpener,
    ) -> Self {
        self.candidate_opener = Some(opener);
        self
    }
}

fn fail(code: ErrorCode, message: String, detail: Vec<(String, JsonValue)>) -> WeftonError {
    let mut details = BTreeMap::new();
    for (key, value) in detail {
        details.insert(key, value);
    }
    wefton_foundation::core_error::wefton_error(
        code,
        &message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn changed_source() -> WeftonError {
    fail(
        ErrorCode::Forbidden,
        "Review copy refused: review copy source changed during copy".to_string(),
        vec![("reason".to_string(), s("source_changed"))],
    )
}

fn too_large(max_bytes: u64, need: u64) -> WeftonError {
    let raise =
        wefton_foundation::next_command::PrintedCommand::wefton(&["project", "limits", "set"])
            .arg(format!("review.copy_max_bytes={need}"));
    fail(
        ErrorCode::LimitExceeded,
        format!(
            "Review copy refused: files exceed the {max_bytes} byte limit (policy.limits.review.copy_max_bytes). Raise the limit to at least {need} (`{raise}`) or free disk space / 審查副本超過 {max_bytes} 位元組上限；請將上限提高到至少 {need}（`{raise}`）或清出磁碟空間"
        ),
        vec![
            ("reason".to_string(), s("review_copy_too_large")),
            (
                "max_bytes".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(max_bytes)),
            ),
        ],
    )
}

/// The disk a copy lands on, for asking it when a write fails.
pub(crate) struct CopyDisk<'a> {
    pub(crate) fs: &'a dyn FilesystemPort,
    pub(crate) dir: &'a Path,
}

// Ports without disk accounting opt out explicitly. A failed measurement
// on a supported disk must not grant the copy unlimited space.
fn copy_free_space(fs: &dyn FilesystemPort, dir: &Path) -> Result<Option<u64>, WeftonError> {
    match fs.disk_space(dir) {
        Ok((_, free)) => Ok(Some(free)),
        Err(error) if error.code == ErrorCode::Unsupported => Ok(None),
        Err(mut error) => {
            error.message = format!(
                "Cannot check free space for the review copy / 無法檢查審查副本的可用空間: {}",
                error.message
            );
            Err(error)
        }
    }
}

impl CopyDisk<'_> {
    // Keep the original diagnostics for ordinary directory and link
    // failures. A rejected name needs the context of the copy entry.
    fn path_error(&self, relative: &Path, error: WeftonError) -> WeftonError {
        if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "EUNSAFE")
        {
            self.write_error(relative, error)
        } else {
            full_disk_instead(self.fs, self.dir, error)
        }
    }

    fn write_error(&self, relative: &Path, error: WeftonError) -> WeftonError {
        let name = relative.to_string_lossy();
        let named = fail(
            error.code,
            format!(
                "Review copy entry \"{}\" cannot be written: {} / 無法寫入審查副本項目",
                name.escape_debug(),
                error.message
            ),
            error.details.into_iter().collect(),
        );
        full_disk_instead(self.fs, self.dir, named)
    }
}

fn no_space() -> WeftonError {
    fail(
        ErrorCode::LimitExceeded,
        "Review copy failed: the data disk is full. Free some disk space (`wefton status` shows what wefton holds); the review then starts by itself / 審查副本失敗：資料磁碟已滿。請清出磁碟空間（`wefton status` 可看 wefton 占用量），之後審查會自動開始".to_string(),
        vec![("reason".to_string(), s("review_copy_no_space"))],
    )
}

/// A copy write failed: when the write itself says the disk or quota is full
/// (read before its partial file was removed), or when the data disk holds
/// almost nothing, the failure is the full disk, not the write. Anything else
/// keeps the write's own error.
pub(crate) fn full_disk_instead(
    fs: &dyn FilesystemPort,
    dir: &Path,
    error: WeftonError,
) -> WeftonError {
    if error.code == ErrorCode::LimitExceeded
        && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "disk_full")
    {
        return no_space();
    }
    let full = fs
        .disk_space(dir)
        .ok()
        .map(|(_, free)| free)
        .is_some_and(|free| free < 4096);
    if !full {
        return error;
    }
    no_space()
}

fn refused_removal(message: &str, reason: &str) -> WeftonError {
    fail(
        ErrorCode::Forbidden,
        format!("Review copy removal refused: {message}"),
        vec![("reason".to_string(), s(reason))],
    )
}

fn replaced_envelope() -> WeftonError {
    fail(
        ErrorCode::Forbidden,
        "Review copy cleanup refused: cleanup envelope was replaced".to_string(),
        vec![("reason".to_string(), s("envelope_replaced"))],
    )
}

fn removal_reason_text(reason: &CopyRemovalReason) -> &'static str {
    match reason {
        CopyRemovalReason::Verdict => "verdict",
        CopyRemovalReason::Failure => "failure",
        CopyRemovalReason::Cancel => "cancel",
        CopyRemovalReason::Retire => "reviewer_retired",
        CopyRemovalReason::Timeout => "timeout",
        CopyRemovalReason::Reassigned => "reassigned",
        CopyRemovalReason::StaleSweep => "stale_sweep",
    }
}

fn required_text(value: &str, name: &str) -> Result<(), WeftonError> {
    if value.trim().is_empty() {
        return Err(fail(
            ErrorCode::InvalidInput,
            format!("{name} is required"),
            vec![],
        ));
    }
    Ok(())
}

static AUDIT_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn entry_identity(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    path: &Path,
) -> Result<EntryIdentity, WeftonError> {
    let pinned = fs.checked_path(path, false)?;
    let identity = pinned.identity();
    pinned.close()?;
    identity.ok_or_else(changed_source)
}

pub(crate) fn acquire_directory(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    path: &Path,
) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
    let pinned = fs.checked_path(path, false)?;
    let identity = pinned.identity().ok_or_else(changed_source)?;
    pinned.close()?;
    if identity.kind != EntryKind::Directory {
        return Err(changed_source());
    }
    fs.acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
        registered_source: path.to_path_buf(),
        authorized_identity: identity,
    })
}

fn ensure_directory(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    path: &Path,
) -> Result<(), WeftonError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty() && *parent != path)
    {
        ensure_directory(fs, parent)?;
    }
    let pinned = fs.checked_path(path, true)?;
    let identity = pinned.identity();
    pinned.close()?;
    if let Some(identity) = identity {
        return if identity.kind == EntryKind::Directory {
            Ok(())
        } else {
            Err(changed_source())
        };
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let boundary = acquire_directory(fs, parent)?;
    let name = path.file_name().ok_or_else(changed_source)?;
    let created = boundary.create_private_directory(Path::new(name));
    let closed = boundary.close();
    created?;
    closed
}

pub(crate) fn ensure_contained_directory(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &Path,
) -> Result<(), WeftonError> {
    let mut current = PathBuf::new();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(changed_source());
        };
        current = boundary_child(&current, name);
        if matches!(boundary.read_link(&current), Ok(Some(_))) {
            return Err(changed_source());
        }
        match boundary.stat(&current)? {
            Some(identity) if identity.kind == EntryKind::Directory => {}
            Some(_) => return Err(changed_source()),
            None => {
                boundary.create_private_directory(&current)?;
            }
        }
    }
    Ok(())
}

fn boundary_child(parent: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let mut child = parent.as_os_str().to_os_string();
    if !child.is_empty() {
        child.push("/");
    }
    child.push(name);
    PathBuf::from(child)
}
fn inspect_entry(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    path: &Path,
) -> Result<(Option<EntryIdentity>, bool), WeftonError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path.file_name().ok_or_else(changed_source)?;
    let boundary = acquire_directory(fs, parent)?;
    let link = boundary.read_link(Path::new(name));
    let stat = boundary.stat(Path::new(name));
    boundary.close()?;
    if matches!(link, Ok(Some(_))) {
        Ok((None, true))
    } else {
        Ok((stat?, false))
    }
}

fn remove_envelope(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    envelope: &Path,
    identity: &EntryIdentity,
) -> Result<(), WeftonError> {
    let parent = envelope.parent().ok_or_else(changed_source)?;
    let name = envelope.file_name().ok_or_else(changed_source)?;
    let boundary = acquire_directory(fs, parent)?;
    let name = Path::new(name);
    let removed = remove_disposable_tree(boundary.as_ref(), name, identity);
    let closed = boundary.close();
    removed?;
    closed
}

pub(crate) fn remove_disposable_tree(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    name: &Path,
    identity: &EntryIdentity,
) -> Result<(), WeftonError> {
    // The reviewer built and edited in it: whatever was left is emptied first.
    boundary.empty_disposable_tree(name, identity)?;
    if !boundary.remove_tree_expect(name, identity)? {
        return Err(changed_source());
    }
    Ok(())
}

fn move_envelope(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    source: &Path,
    destination: &Path,
    identity: &EntryIdentity,
) -> Result<(), WeftonError> {
    let source_parent = source.parent().ok_or_else(changed_source)?;
    let destination_parent = destination.parent().ok_or_else(changed_source)?;
    let source_name = source.file_name().ok_or_else(changed_source)?;
    let destination_name = destination.file_name().ok_or_else(changed_source)?;
    ensure_directory(fs, destination_parent)?;
    let source_boundary = acquire_directory(fs, source_parent)?;
    let destination_boundary = acquire_directory(fs, destination_parent)?;
    let moved: Result<(), WeftonError> = (|| {
        let mut owned_source =
            source_boundary.acquire_owned(Path::new(source_name), identity, "review-copy")?;
        let mut owned_destination =
            destination_boundary.create_directory(Path::new(destination_name))?;
        if let Err(error) = owned_source.rename(owned_destination.as_mut()) {
            let _ = owned_destination.remove();
            return Err(error);
        }
        Ok(())
    })();
    let source_closed = source_boundary.close();
    let destination_closed = destination_boundary.close();
    moved?;
    let _ = source_closed;
    let _ = destination_closed;
    Ok(())
}

#[cfg(windows)]
fn ordinary_path(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

#[cfg(not(windows))]
fn ordinary_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[cfg(windows)]
fn lexical_normalize(path: &Path) -> PathBuf {
    path.to_str()
        .map(lexical_normalize_text)
        .map(PathBuf::from)
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(not(windows))]
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            _ => out.push(part.as_os_str()),
        }
    }
    out
}

#[cfg(windows)]
fn slash_join(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    if dir.as_os_str().is_empty() {
        return PathBuf::from(name);
    }
    PathBuf::from(format!(
        "{}/{}",
        dir.to_string_lossy().replace('\\', "/"),
        name.to_string_lossy()
    ))
}

#[cfg(not(windows))]
fn slash_join(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    dir.join(name)
}

#[cfg(any(windows, test))]
// SAFETY: single pass over split segments; segment count strictly decreases or stays, never loops on the path.
fn lexical_normalize_text(text: &str) -> String {
    let unified = text.replace('\\', "/");
    let unified = if let Some(rest) = unified.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else if let Some(rest) = unified.strip_prefix("//?/") {
        rest.to_string()
    } else {
        unified
    };
    let (root, rest, drive_relative) = if let Some(rest) = unified.strip_prefix("//") {
        let mut offset = 2;
        let mut root_parts = Vec::new();
        for part in rest.split('/') {
            if root_parts.len() == 2 {
                break;
            }
            offset += part.len() + 1;
            if !part.is_empty() {
                root_parts.push(part);
            }
        }
        let root = if root_parts.is_empty() {
            "//".to_string()
        } else {
            format!("//{}", root_parts.join("/"))
        };
        (root, &unified[offset.min(unified.len())..], false)
    } else if unified.len() >= 2
        && unified.as_bytes()[0].is_ascii_alphabetic()
        && unified.as_bytes()[1] == b':'
    {
        if unified.as_bytes().get(2) == Some(&b'/') {
            (unified[..3].to_string(), &unified[3..], false)
        } else {
            (unified[..2].to_string(), &unified[2..], true)
        }
    } else if let Some(rest) = unified.strip_prefix('/') {
        ("/".to_string(), rest, false)
    } else {
        (String::new(), unified.as_str(), false)
    };
    let mut segments: Vec<&str> = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            part => segments.push(part),
        }
    }
    if segments.is_empty() {
        return root;
    }
    if root.is_empty() || root.ends_with('/') || drive_relative {
        format!("{root}{}", segments.join("/"))
    } else {
        format!("{root}/{}", segments.join("/"))
    }
}

fn resolve_path(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    path: &Path,
    what: &str,
) -> Result<PathBuf, WeftonError> {
    fs.real_path(path).map_err(|error| {
        fail(
            ErrorCode::IoError,
            format!(
                "Review copy path cannot be resolved ({what}): {}",
                error.message
            ),
            vec![],
        )
    })
}

pub fn review_copies(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _project_id: String,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::review_copy::ReviewCopies {
    let copies = crate::review_copy::ReviewCopies {
        _state,
        _project_id,
        _clock,
        _git: None,
        #[cfg(windows)]
        candidate_opener: None,
    };
    #[cfg(windows)]
    if let Some(opener) = archive_copy::installed_candidate_opener() {
        return copies.with_windows_candidate_opener(opener);
    }
    copies
}

pub fn review_copy_project_id(_copies: &crate::review_copy::ReviewCopies) -> &str {
    &_copies._project_id
}

pub fn create_review_copy(
    _copies: &crate::review_copy::ReviewCopies,
    _request: &crate::review_copy::CreateCopyRequest,
) -> Result<crate::review_copy::ReviewCopy, wefton_foundation::core_error::WeftonError> {
    create_copy_at(
        _copies,
        _request,
        None,
        None,
        &instructions::ReviewInstructions::default(),
        None,
    )
}

fn retain_without_touch(
    copies: &ReviewCopies,
    copy: &ReviewCopy,
    reason_text: &str,
) -> Result<CopyRemoval, WeftonError> {
    audit_copy(
        copies,
        "review.copy_retained",
        copy,
        reason_text,
        vec![
            ("copyDir".to_string(), s(&copy.dir.to_string_lossy())),
            ("tmpDir".to_string(), s(&copy.tmp_dir.to_string_lossy())),
            ("rootDir".to_string(), s(&copy.root_dir.to_string_lossy())),
            ("retained".to_string(), s(&copy.root_dir.to_string_lossy())),
        ],
    )?;
    Ok(CopyRemoval {
        removed: false,
        retained: Some(copy.root_dir.clone()),
    })
}

fn unlink_tampered_leaves(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    envelope: &Path,
    expected: &EntryIdentity,
) {
    let Ok(boundary) = acquire_directory(fs, envelope) else {
        return;
    };
    if boundary.identity() == *expected {
        unlink_tampered_leaves_in(boundary.as_ref());
    }
    let _ = boundary.close();
}

fn unlink_tampered_leaves_in(boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary) {
    let mut stack = vec![PathBuf::new()];
    let mut entries_left = 100_000;
    let mut names_left = 16 * 1024 * 1024;
    while let Some(dir) = stack.pop() {
        let Ok(listing) = boundary.list_entries_bounded(&dir, entries_left, names_left) else {
            return;
        };
        entries_left -= listing.len();
        for entry in listing {
            names_left -= entry.name.as_os_str().as_encoded_bytes().len();
            let Some(name) = entry.name.file_name() else {
                continue;
            };
            let child = slash_join(&dir, name);
            use wefton_state_ports::filesystem::ListedKind;
            match entry.kind {
                ListedKind::Symlink => {
                    let _ = boundary.remove_link(&child);
                }
                ListedKind::Directory => stack.push(child),
                _ => {}
            }
        }
    }
}

fn validate_isolation(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    isolation: &crate::review_isolation::ReviewIsolation,
) -> Result<(), WeftonError> {
    if isolation.directories.is_empty() {
        return Err(replaced_envelope());
    }
    for directory in &isolation.directories {
        let live = entry_identity(fs, &directory.path).map_err(|_| replaced_envelope())?;
        if live.kind != EntryKind::Directory
            || directory.identity.kind != EntryKind::Directory
            || (live.device, live.inode) != (directory.identity.device, directory.identity.inode)
        {
            return Err(replaced_envelope());
        }
    }
    Ok(())
}

fn validate_descriptor_file(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    envelope: &Path,
) -> Result<(), WeftonError> {
    let boundary = acquire_directory(fs, envelope)?;
    let bytes = boundary.read_bounded(Path::new(DESCRIPTOR_NAME), 64 * 1024);
    boundary.close()?;
    validate_descriptor_bytes(fs, envelope, &bytes.map_err(|_| replaced_envelope())?)
}

fn validate_descriptor_bytes(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    envelope: &Path,
    bytes: &[u8],
) -> Result<(), WeftonError> {
    let text = std::str::from_utf8(bytes).map_err(|_| replaced_envelope())?;
    let Some(descriptor) = parse_descriptor(text) else {
        return Err(replaced_envelope());
    };
    if !descriptor_matches_envelope(&descriptor, envelope) {
        return Err(replaced_envelope());
    }
    for directory in &descriptor.1 {
        let live_path = Path::new(directory);
        let Ok(resolved) = fs.real_path(live_path) else {
            return Err(replaced_envelope());
        };
        if ordinary_path(&resolved) != ordinary_path(Path::new(directory)) {
            return Err(replaced_envelope());
        }
        let pinned = fs
            .checked_path(live_path, false)
            .map_err(|_| replaced_envelope())?;
        let identity = pinned.identity();
        pinned.close().map_err(|_| replaced_envelope())?;
        if !matches!(identity.map(|entry| entry.kind), Some(EntryKind::Directory)) {
            return Err(replaced_envelope());
        }
    }
    Ok(())
}

pub(crate) fn scope_error() -> WeftonError {
    fail(
        ErrorCode::Forbidden,
        "Review copy project scope is unavailable".to_string(),
        vec![("reason".to_string(), s("project_scope_unavailable"))],
    )
}

pub(crate) fn require_project_scope(copies: &ReviewCopies) -> Result<(), WeftonError> {
    if copies._project_id.trim().is_empty() {
        Err(scope_error())
    } else {
        Ok(())
    }
}

/// Proof that the calling project may remove the named envelope: either its
/// own binding row names it, or no project's does (a pre-binding legacy copy
/// that no one claims). Only `check_envelope_ownership` can make one (the
/// checked name is sealed in a private field), and the single envelope
/// removal below consumes one and refuses a target it does not name, so no
/// removal path can skip or redirect the ownership question.
pub(crate) struct OwnedEnvelope {
    envelope: String,
}

/// The one ownership question for every review-copy removal: a copy that
/// another project's binding row names belongs to that project, whatever this
/// project's records say about it. Pre-binding copies (no row anywhere) stay
/// removable by the sweeping project; anything without a usable name is
/// refused (fail closed).
pub(crate) fn check_envelope_ownership(
    copies: &ReviewCopies,
    envelope_name: &str,
) -> Result<OwnedEnvelope, WeftonError> {
    if envelope_name.is_empty() {
        return Err(refused_removal(
            "review copy has no usable name",
            "review_copy_not_owned",
        ));
    }
    let owns = |project: &str| -> Result<bool, WeftonError> {
        Ok(copies
            ._state
            .project_store(project)?
            .get(
                binding::COLLECTION,
                &binding::binding_id(project, envelope_name),
            )?
            .is_some())
    };
    if owns(&copies._project_id)? {
        return Ok(OwnedEnvelope {
            envelope: envelope_name.to_owned(),
        });
    }
    use wefton_state_ports::store::Bounded;
    let Bounded::Complete(projects) =
        copies
            ._state
            .store()
            .list_bounded("projects", &|_| true, 10_000, 10_000)?
    else {
        return Err(scope_error());
    };
    for project in projects {
        if project.id != copies._project_id && owns(&project.id)? {
            return Err(refused_removal(
                "review copy belongs to another project",
                "review_copy_not_owned",
            ));
        }
    }
    Ok(OwnedEnvelope {
        envelope: envelope_name.to_owned(),
    })
}

/// What the single envelope removal did.
pub(crate) enum OwnedRemovalOutcome {
    Removed,
    Retained(PathBuf),
}

/// The single place that deletes or quarantines a review-copy envelope. Every
/// removal path (guarded, legacy, expire) proves ownership first and passes
/// the proof here; no other function calls `remove_envelope` or
/// `move_envelope` (the `only_the_owned_removal_calls_envelope_removal` test
/// reads this file to prove it). A proof for another envelope is refused
/// without touching anything (fail closed).
pub(crate) fn remove_owned_envelope(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    envelope: &Path,
    retained_dir: &Path,
    owned: &OwnedEnvelope,
    identity: &EntryIdentity,
) -> OwnedRemovalOutcome {
    if envelope.file_name().and_then(|name| name.to_str()) != Some(owned.envelope.as_str()) {
        return OwnedRemovalOutcome::Retained(envelope.to_path_buf());
    }
    if remove_envelope(fs, envelope, identity).is_ok() {
        return OwnedRemovalOutcome::Removed;
    }
    let base = envelope
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "review-copy".to_string());
    let destination = retained_dir.join(format!(
        "{base}-{}",
        AUDIT_SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    if move_envelope(fs, envelope, &destination, identity).is_ok() {
        OwnedRemovalOutcome::Retained(destination)
    } else {
        OwnedRemovalOutcome::Retained(envelope.to_path_buf())
    }
}

pub fn remove_review_copy(
    _copies: &crate::review_copy::ReviewCopies,
    _copy: &crate::review_copy::ReviewCopy,
    _reason: crate::review_copy::CopyRemovalReason,
) -> Result<crate::review_copy::CopyRemoval, wefton_foundation::core_error::WeftonError> {
    require_project_scope(_copies)?;
    let reason_text = removal_reason_text(&_reason);
    if _copy.dir.as_os_str().is_empty() {
        return Err(fail(
            ErrorCode::InvalidInput,
            "Review copy removal refused: dataDir and copyDir are required".to_string(),
            vec![],
        ));
    }
    if _copy.root_dir.as_os_str().is_empty() {
        return Err(fail(
            ErrorCode::InvalidInput,
            "Review copy removal refused: invalid envelope".to_string(),
            vec![],
        ));
    }
    if _copy.tmp_dir.as_os_str().is_empty() {
        return Err(fail(
            ErrorCode::InvalidInput,
            "Review copy removal refused: tmpDir is required".to_string(),
            vec![],
        ));
    }
    let Some(data_dir) = _copy.root_dir.parent().and_then(|parent| parent.parent()) else {
        return Err(fail(
            ErrorCode::InvalidInput,
            "Review copy removal refused: invalid envelope".to_string(),
            vec![],
        ));
    };
    let fs = _copies._state.filesystem();
    let data_dir = ordinary_path(data_dir);
    if data_dir != ordinary_path(&fs.bound_data_root()?) {
        return Err(refused_removal(
            "path is outside the bound data directory",
            "outside_root",
        ));
    }
    #[cfg(windows)]
    let native = _copy.isolation.directories.len() > 2
        || _copy
            .root_dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(NATIVE_REVIEW_COPY_PREFIX));
    #[cfg(not(windows))]
    let native = false;
    #[cfg(windows)]
    let _removal_guard = native
        .then(|| windows_run::authorize_removal(_copies, _copy, None, false))
        .transpose()?;
    let lexical_root = data_dir.join(REVIEW_COPY_DIRNAME);
    match inspect_entry(fs, &lexical_root) {
        Ok((_, true)) => {
            return retain_without_touch(_copies, _copy, reason_text);
        }
        Ok((Some(_), false)) => {}
        Ok((None, false)) => {
            audit_copy(_copies, "review.copy_removed", _copy, reason_text, vec![])?;
            return Ok(CopyRemoval {
                removed: true,
                retained: None,
            });
        }
        Err(_) => return retain_without_touch(_copies, _copy, reason_text),
    }
    let root_canon = resolve_path(fs, &lexical_root, "review-copies")?;
    let Ok(envelope_canon) = fs.real_path(&_copy.root_dir) else {
        return Err(refused_removal("invalid envelope", "invalid_envelope"));
    };
    if ordinary_path(&envelope_canon).parent() != Some(ordinary_path(&root_canon).as_path()) {
        return Err(refused_removal("invalid envelope", "invalid_envelope"));
    }
    let expected_copy =
        lexical_normalize(&ordinary_path(&envelope_canon.join("work").join("files")));
    let expected_tmp = lexical_normalize(&ordinary_path(
        &envelope_canon.join("scratch").join("files"),
    ));
    let tmp_link = matches!(inspect_entry(fs, &_copy.tmp_dir), Ok((_, true)));
    match inspect_entry(fs, &_copy.dir) {
        Ok((_, true)) => {
            return Err(refused_removal(
                "path escapes through a symlink",
                "symlink_escape",
            ));
        }
        Ok((Some(_), false)) => {
            let dir_canon = resolve_path(fs, &_copy.dir, "copyDir")?;
            if lexical_normalize(&ordinary_path(&dir_canon)) != expected_copy {
                if !ordinary_path(&dir_canon).starts_with(ordinary_path(&root_canon))
                    || ordinary_path(&dir_canon) == ordinary_path(&root_canon)
                {
                    return Err(refused_removal(
                        "path is outside the review-copies root",
                        "outside_root",
                    ));
                }
                return Err(refused_removal("invalid envelope", "invalid_envelope"));
            }
        }
        Ok((None, false)) | Err(_) => {
            if !_copy.dir.is_absolute()
                || lexical_normalize(ordinary_path(&_copy.dir).as_path()) != expected_copy
            {
                return Err(refused_removal(
                    "path is outside the review-copies root",
                    "outside_root",
                ));
            }
        }
    }
    if tmp_link && lexical_normalize(ordinary_path(&_copy.tmp_dir).as_path()) != expected_tmp {
        return Err(refused_removal(
            "path is outside the review-copies root",
            "outside_root",
        ));
    }
    if !tmp_link {
        match inspect_entry(fs, &_copy.tmp_dir) {
            Ok((Some(_), false)) => {
                let tmp_canon = resolve_path(fs, &_copy.tmp_dir, "tmpDir")?;
                if lexical_normalize(&ordinary_path(&tmp_canon)) != expected_tmp {
                    if !ordinary_path(&tmp_canon).starts_with(ordinary_path(&root_canon))
                        || ordinary_path(&tmp_canon) == ordinary_path(&root_canon)
                    {
                        return Err(refused_removal(
                            "path is outside the review-copies root",
                            "outside_root",
                        ));
                    }
                    return Err(refused_removal("invalid envelope", "invalid_envelope"));
                }
            }
            _ => {
                if !_copy.tmp_dir.is_absolute()
                    || lexical_normalize(ordinary_path(&_copy.tmp_dir).as_path()) != expected_tmp
                {
                    return Err(refused_removal(
                        "path is outside the review-copies root",
                        "outside_root",
                    ));
                }
            }
        }
    }
    validate_isolation(fs, &_copy.isolation)?;
    validate_descriptor_file(fs, &envelope_canon)?;
    // Ownership is proven after the input validation above (so malformed
    // inputs keep their InvalidInput errors) and before anything mutates the
    // envelope. A name that cannot be checked is refused, not skipped.
    // The checked name is the canonical envelope's, not the
    // caller-supplied root_dir's, which may alias another envelope.
    let owned = {
        let Some(name) = envelope_canon.file_name().and_then(|name| name.to_str()) else {
            return Err(refused_removal(
                "review copy has no usable name",
                "review_copy_not_owned",
            ));
        };
        check_envelope_ownership(_copies, name)?
    };
    let expected = _copy
        .isolation
        .directories
        .iter()
        .find(|dir| ordinary_path(&dir.path) == ordinary_path(&envelope_canon))
        .map(|dir| &dir.identity)
        .ok_or_else(replaced_envelope)?;
    let live = entry_identity(fs, &envelope_canon)?;
    // Attachment records encode device and inode. A sweep also knows the
    // birth time from its checked boundary. Preserve it through removal.
    if (live.device, live.inode) != (expected.device, expected.inode)
        || live.kind != expected.kind
        || (expected.birth_time != std::time::UNIX_EPOCH && live.birth_time != expected.birth_time)
    {
        return Err(replaced_envelope());
    }
    let envelope_identity = &live;
    if cfg!(windows) && !native {
        unlink_tampered_leaves(fs, &envelope_canon, envelope_identity);
    }
    if matches!(inspect_entry(fs, &lexical_root), Ok((_, true)) | Err(_)) {
        return retain_without_touch(_copies, _copy, reason_text);
    }
    if !native {
        archive_copy::clear_bound_read_only(fs, &envelope_canon, Some(envelope_identity))?;
    }
    #[cfg(windows)]
    if let Some(removal) = &_removal_guard {
        // Windows authorized removal: ownership was proven above (`owned`);
        // the removal itself is identity-checked.
        return match removal.remove(fs, &envelope_canon, &owned) {
            Ok(()) => {
                if native && !matches!(inspect_entry(fs, &_copy.root_dir), Ok((None, false))) {
                    return Err(refused_removal(
                        "review copy removal is not confirmed",
                        "windows_review_copy_retained",
                    ));
                }
                audit_copy(_copies, "review.copy_removed", _copy, reason_text, vec![])?;
                Ok(CopyRemoval {
                    removed: true,
                    retained: None,
                })
            }
            Err(error) => Err(error),
        };
    }
    if native {
        archive_copy::clear_bound_read_only(fs, &envelope_canon, Some(envelope_identity))?;
    }
    let retained_dir = root_canon
        .parent()
        .unwrap_or(&root_canon)
        .join(REVIEW_COPY_RETAINED_DIRNAME);
    match remove_owned_envelope(
        fs,
        &envelope_canon,
        &retained_dir,
        &owned,
        envelope_identity,
    ) {
        OwnedRemovalOutcome::Removed => {
            if native && !matches!(inspect_entry(fs, &_copy.root_dir), Ok((None, false))) {
                return Err(refused_removal(
                    "review copy removal is not confirmed",
                    "windows_review_copy_retained",
                ));
            }
            audit_copy(_copies, "review.copy_removed", _copy, reason_text, vec![])?;
            Ok(CopyRemoval {
                removed: true,
                retained: None,
            })
        }
        OwnedRemovalOutcome::Retained(retained) => {
            audit_copy(
                _copies,
                "review.copy_retained",
                _copy,
                reason_text,
                vec![
                    ("copyDir".to_string(), s(&_copy.dir.to_string_lossy())),
                    ("tmpDir".to_string(), s(&_copy.tmp_dir.to_string_lossy())),
                    ("rootDir".to_string(), s(&_copy.root_dir.to_string_lossy())),
                    ("retained".to_string(), s(&retained.to_string_lossy())),
                ],
            )?;
            Ok(CopyRemoval {
                removed: false,
                retained: Some(retained),
            })
        }
    }
}

pub(crate) fn legacy_sweep_remove(
    copies: &ReviewCopies,
    envelope: &Path,
    identity: &EntryIdentity,
) -> Result<bool, WeftonError> {
    require_project_scope(copies)?;
    // The legacy path proves ownership exactly like the guarded path.
    // A descriptor-less envelope that another project's binding row names is
    // refused; only unclaimed pre-binding copies stay removable.
    let owned = {
        let Some(name) = envelope.file_name().and_then(|name| name.to_str()) else {
            return Err(refused_removal(
                "review copy has no usable name",
                "review_copy_not_owned",
            ));
        };
        check_envelope_ownership(copies, name)?
    };
    let fs = copies._state.filesystem();
    match inspect_entry(fs, envelope) {
        Ok((Some(live), false)) if live == *identity && live.kind == EntryKind::Directory => {}
        _ => return Ok(false),
    }
    let probe = empty_copy(fs, envelope)?;
    if cfg!(windows) {
        unlink_tampered_leaves(fs, envelope, identity);
    }
    archive_copy::clear_bound_read_only(fs, envelope, Some(identity))?;
    let retained_dir = envelope
        .parent()
        .and_then(|parent| parent.parent())
        .map(|data| data.join(REVIEW_COPY_RETAINED_DIRNAME))
        .unwrap_or_else(|| envelope.to_path_buf());
    match remove_owned_envelope(fs, envelope, &retained_dir, &owned, identity) {
        OwnedRemovalOutcome::Removed => {
            audit_copy(copies, "review.copy_removed", &probe, "stale_sweep", vec![])?;
            Ok(true)
        }
        OwnedRemovalOutcome::Retained(intended) => {
            audit_copy(
                copies,
                "review.copy_retained",
                &probe,
                "stale_sweep",
                vec![("retained".to_string(), s(&intended.to_string_lossy()))],
            )?;
            Ok(false)
        }
    }
}

pub fn expire_review_copy(
    _copies: &crate::review_copy::ReviewCopies,
    _task_id: &str,
    _reason: crate::review_copy::CopyRemovalReason,
    _expected_dir: Option<&std::path::Path>,
) -> Result<Option<crate::review_copy::CopyRemoval>, wefton_foundation::core_error::WeftonError> {
    if _copies._project_id.trim().is_empty() {
        return Err(scope_error());
    }
    required_text(_task_id, "task_id")?;
    let store = owner_store(_copies)?;
    let record = store.get("tasks", _task_id)?;
    let Some(record) = record else {
        return Ok(None);
    };
    let Some(copy_value) = record.fields.get("reviewCopy") else {
        return Ok(None);
    };
    if matches!(copy_value, JsonValue::Null) {
        return Ok(None);
    }
    if !matches!(copy_value, JsonValue::Object(fields) if matches!(fields.get("dir"), Some(JsonValue::String(dir)) if !dir.is_empty()))
    {
        return Ok(None);
    }
    let copy = parse_stored_copy(copy_value)?;
    if _expected_dir.is_some_and(|expected| expected != copy.dir.as_path()) {
        return Ok(None);
    }
    let Some(current) = store.get("tasks", _task_id)? else {
        return Ok(None);
    };
    let current_copy = current.fields.get("reviewCopy");
    let Some(current_copy) = current_copy else {
        return Ok(None);
    };
    if !matches!(current_copy, JsonValue::Object(fields) if matches!(fields.get("dir"), Some(JsonValue::String(dir)) if std::ffi::OsStr::new(dir) == copy.dir.as_os_str()))
    {
        return Ok(None);
    }
    let updated_at = task_timestamp(_copies._clock.now())?;
    let removal = expire_parsed_copy(
        _copies,
        _task_id,
        &copy,
        _reason,
        None,
        current.fields.contains_key("winCandidate"),
    )?;
    let mut detach = |stored: &mut StoredRecord| -> Result<Option<StoredRecord>, WeftonError> {
        if stored.fields.get("reviewCopy") == Some(current_copy) {
            stored
                .fields
                .insert("reviewCopy".to_string(), JsonValue::Null);
            stored.fields.insert("updatedAt".into(), updated_at.clone());
            Ok(Some(stored.clone()))
        } else {
            Ok(None)
        }
    };
    store.update("tasks", _task_id, None, &mut detach)?;
    Ok(Some(removal))
}

/// Expire a review copy whose row already detached: a forced cancel
/// commits first, so the value stashed before the commit is passed in.
/// The envelope goes as usual and the expiry is audited; nothing is
/// written back to the row. Returns None when the value is no copy.
pub fn expire_detached_review_copy(
    _copies: &crate::review_copy::ReviewCopies,
    _task_id: &str,
    _copy: &JsonValue,
    _reason: crate::review_copy::CopyRemovalReason,
) -> Result<Option<crate::review_copy::CopyRemoval>, wefton_foundation::core_error::WeftonError> {
    if _copies._project_id.trim().is_empty() {
        return Err(scope_error());
    }
    required_text(_task_id, "task_id")?;
    if !matches!(_copy, JsonValue::Object(fields) if matches!(fields.get("dir"), Some(JsonValue::String(dir)) if !dir.is_empty()))
    {
        return Ok(None);
    }
    let copy = parse_stored_copy(_copy)?;
    let store = owner_store(_copies)?;
    let win_candidate = store
        .get("tasks", _task_id)?
        .is_some_and(|current| current.fields.contains_key("winCandidate"));
    let removal = expire_parsed_copy(_copies, _task_id, &copy, _reason, None, win_candidate)?;
    Ok(Some(removal))
}

/// The removal half of an expiry, without the task detach: the envelope
/// goes as usual and the expiry is audited. `part` names the
/// divided-review part the copy belongs to, if any.
fn expire_parsed_copy(
    _copies: &crate::review_copy::ReviewCopies,
    _task_id: &str,
    copy: &crate::review_copy::ReviewCopy,
    _reason: crate::review_copy::CopyRemovalReason,
    part: Option<&str>,
    win_candidate: bool,
) -> Result<crate::review_copy::CopyRemoval, wefton_foundation::core_error::WeftonError> {
    let reason_text = removal_reason_text(&_reason);
    let fs = _copies._state.filesystem();
    let copies_root = ordinary_path(&fs.bound_data_root()?).join(REVIEW_COPY_DIRNAME);
    let ordinary_root_dir = ordinary_path(&copy.root_dir);
    let already_removed = ordinary_root_dir.parent() == Some(copies_root.as_path())
        && ordinary_path(&copy.dir) == ordinary_root_dir.join("work").join("files")
        && ordinary_path(&copy.tmp_dir) == ordinary_root_dir.join("scratch").join("files")
        && matches!(inspect_entry(fs, &copy.root_dir), Ok((None, false)));
    #[cfg(windows)]
    let native = copy.isolation.directories.len() > 2 || win_candidate;
    #[cfg(not(windows))]
    let _ = win_candidate;
    #[cfg(windows)]
    let _removal_guard = (native && (already_removed || copy.isolation.directories.len() != 4))
        .then(|| windows_run::authorize_removal(_copies, copy, Some(_task_id), already_removed))
        .transpose()?;
    let removal = if already_removed {
        audit_copy(_copies, "review.copy_removed", copy, reason_text, vec![])?;
        CopyRemoval {
            removed: true,
            retained: None,
        }
    } else {
        remove_review_copy(_copies, copy, _reason)?
    };
    #[cfg(windows)]
    if native && !removal.removed {
        return Err(refused_removal(
            "review copy could not be removed",
            "windows_review_copy_retained",
        ));
    }
    let reviewer = if copy.reviewer_agent_id.is_empty() {
        None
    } else {
        Some(copy.reviewer_agent_id.clone())
    };
    let mut extra = vec![
        ("projectId".into(), s(&_copies._project_id)),
        ("copyDir".into(), s(&copy.dir.to_string_lossy())),
        ("removed".into(), JsonValue::Bool(removal.removed)),
    ];
    if let Some(part) = part {
        extra.push(("part".into(), s(part)));
    }
    stage_audit(
        &_copies._state,
        "review.copy_expired",
        Some(_task_id),
        reviewer.as_deref(),
        reason_text,
        extra,
    )?;
    Ok(removal)
}

/// Whether the reviewer changed anything in the copy: a file added,
/// removed or rewritten, a link changed, or a mode flipped, against the
/// base manifest written at creation. A missing or unreadable manifest,
/// a truncated walk, or a manifest that is not this copy's counts as
/// changed: the drop keeps what it cannot prove untouched.
pub fn review_copy_changed(
    _copies: &crate::review_copy::ReviewCopies,
    copy: &crate::review_copy::ReviewCopy,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let fs = _copies._state.filesystem();
    let Some(manifest) = base_manifest::read_base_manifest(fs, &copy.root_dir)? else {
        return Ok(true);
    };
    if manifest.truncated || manifest.source != copy.isolation.source {
        return Ok(true);
    }
    let boundary = base_manifest::open_directory(fs, &copy.dir)?;
    let changed = (|| {
        let walk = base_manifest::walk_tree(
            boundary.as_ref(),
            crate::review_record::patch_max_inventory_entries(),
            &|_| true,
        )?;
        if walk.truncated {
            return Ok(true);
        }
        // Removed or rewritten.
        for (path, base) in &manifest.files {
            match walk.entries.get(path) {
                None => return Ok(true),
                Some(base_manifest::TreeEntry::File(identity)) => {
                    if let Some(mode) = base.mode {
                        match boundary.file_mode(Path::new(path), identity) {
                            Ok(now) if now != mode => return Ok(true),
                            Ok(_) => {}
                            Err(error) if error.code == ErrorCode::Unsupported => {}
                            Err(error) => return Err(error),
                        }
                    }
                    let (size, sha) =
                        boundary.digest_file(Path::new(path), base.size.saturating_add(1))?;
                    if size != base.size || sha != base.sha256 {
                        return Ok(true);
                    }
                }
                // A link or a special file where a file was.
                _ => return Ok(true),
            }
        }
        for (path, target) in &manifest.links {
            if walk.entries.get(path) != Some(&base_manifest::TreeEntry::Link(target.clone())) {
                return Ok(true);
            }
        }
        // Added.
        for path in walk.entries.keys() {
            if !manifest.files.contains_key(path) && !manifest.links.contains_key(path) {
                return Ok(true);
            }
        }
        Ok(false)
    })();
    let closed = boundary.close();
    let changed = changed?;
    closed?;
    Ok(changed)
}

/// Whether one attached copy holds changes, for the drop to name it.
/// Read-only: the drop removes no copy at all, and the regular sweep
/// takes idle ones later. `None` when the value is no copy (legacy
/// shape). A check that cannot complete counts as changed: the drop
/// names what it cannot prove untouched.
pub fn drop_copy_changed(
    _copies: &crate::review_copy::ReviewCopies,
    _task_id: &str,
    copy_value: &JsonValue,
) -> Result<Option<(bool, std::path::PathBuf)>, wefton_foundation::core_error::WeftonError> {
    if _copies._project_id.trim().is_empty() {
        return Err(scope_error());
    }
    required_text(_task_id, "task_id")?;
    if !matches!(copy_value, JsonValue::Object(fields) if matches!(fields.get("dir"), Some(JsonValue::String(dir)) if !dir.is_empty()))
    {
        return Ok(None);
    }
    let copy = parse_stored_copy(copy_value)?;
    Ok(Some((
        review_copy_changed(_copies, &copy).unwrap_or(true),
        copy.dir.clone(),
    )))
}

pub fn sweep_stale_review_copies(
    copies: &crate::review_copy::ReviewCopies,
    request: &crate::review_copy::SweepRequest,
) -> Result<crate::review_copy::SweepResult, wefton_foundation::core_error::WeftonError> {
    crate::review_copy_sweep::sweep_stale_review_copies(copies, request)
}

/// Resolve the copy by the exact request. The task-level copy of a
/// partitioned review is only the most recent assignment.
fn launch_copy_attachment<'a>(
    fields: &'a BTreeMap<String, JsonValue>,
    reviewer: &str,
    report_revision: u64,
    request: &str,
) -> Result<&'a JsonValue, WeftonError> {
    use crate::review_assign::lifecycle::{fields as object, string, unsigned};
    if request.is_empty() || unsigned(fields, "reportRevision") != Some(report_revision) {
        return Err(changed_source());
    }
    if crate::review::parts::parts_manifest_present(fields) {
        let parts = fields
            .get("reviewParts")
            .and_then(object)
            .filter(|parts| parts.len() <= crate::review::parts::MAX_PARTS)
            .ok_or_else(changed_source)?;
        let mut matches = parts.values().filter_map(object).filter(|part| {
            string(part, "request") == Some(request) && string(part, "reviewer") == Some(reviewer)
        });
        let (Some(part), None) = (matches.next(), matches.next()) else {
            return Err(changed_source());
        };
        return part.get("copy").ok_or_else(changed_source);
    }
    if string(fields, "reviewerAgentId") != Some(reviewer)
        || string(fields, "reviewRequestMessageId") != Some(request)
    {
        return Err(changed_source());
    }
    fields.get("reviewCopy").ok_or_else(changed_source)
}

pub fn review_launch_copy(
    state: &dyn StatePorts,
    checks: &crate::review_isolation::ReviewIsolationChecks,
    project: &str,
    task: &str,
    reviewer: &str,
    report_revision: u64,
    request: &str,
) -> Result<ReviewCopy, WeftonError> {
    let row = state
        .project_store(project)?
        .get("tasks", task)?
        .ok_or_else(changed_source)?;
    let attached = launch_copy_attachment(&row.fields, reviewer, report_revision, request)?;
    let copy = parse_stored_copy(attached)?;
    if copy.reviewer_agent_id != reviewer || copy.report_revision != report_revision {
        return Err(changed_source());
    }
    let part_request = crate::review::parts::parts_manifest_present(&row.fields).then_some(request);
    let context = crate::review_isolation::IsolationContext {
        data_dir: state.filesystem().bound_data_root()?,
        root_dir: copy.root_dir.clone(),
        copy_dir: copy.dir.clone(),
        tmp_dir: copy.tmp_dir.clone(),
        worktree: copy.isolation.source.clone(),
    };
    crate::review_isolation::validate_review_launch(checks, &context)
        .and_then(|()| binding::verify_launch_binding(state, project, task, &copy, part_request))
        .map_err(mark_copy_start_refusal)?;
    Ok(copy)
}

fn mark_copy_start_refusal(mut error: WeftonError) -> WeftonError {
    if error.details.get("reason") == Some(&s("EUNSAFE")) {
        error.details.insert(
            wefton_contracts::review_wait::COPY_START_REFUSAL.into(),
            JsonValue::Bool(true),
        );
    }
    error
}

#[cfg(windows)]
pub fn assigned_windows_review_copy(
    state: &dyn StatePorts,
    project: &str,
    task: &str,
    reviewer: &str,
    revision: u64,
    request: &str,
) -> Result<ReviewCopy, WeftonError> {
    use crate::review_assign::lifecycle::task as task_record;
    let store = state.project_store(project)?;
    let row = task_record(store, project, task)?;
    let source = archive_copy::candidate_report(&row, |id| task_record(store, project, id))?;
    let candidate = archive_copy::WindowsReviewCandidate::from_report(project, &source)?;
    if crate::review_assign::lifecycle::unsigned(&row.fields, "reportRevision") != Some(revision) {
        return Err(changed_source());
    }
    let (request, copy) = windows_review_binding(&row, reviewer, Some(request))?;
    let repo = archive_copy::open_windows_candidate_repo(state, &candidate)?;
    validate_windows_review_copy(
        state,
        store,
        &row,
        reviewer,
        (&request, &copy),
        &candidate,
        repo.as_ref(),
    )
}

/// The assignment a reviewer's Windows review belongs to, as its request id
/// and stored review copy. A report reviewed in parts binds each reviewer to
/// the part it was assigned, named by its request; any other review binds to
/// the task's single assignment. A request must identify exactly one copy.
#[cfg(any(windows, test))]
fn windows_review_binding(
    row: &StoredRecord,
    reviewer: &str,
    request: Option<&str>,
) -> Result<(String, JsonValue), WeftonError> {
    use crate::review_assign::lifecycle::string;
    if let Some(request) = request {
        let revision = crate::review_assign::lifecycle::unsigned(&row.fields, "reportRevision")
            .ok_or_else(changed_source)?;
        let copy = launch_copy_attachment(&row.fields, reviewer, revision, request)?;
        return Ok((request.to_owned(), copy.clone()));
    }
    if let Some(parts) = crate::review::parts::parts_state(&row.fields) {
        // A reviewer can take another part after finishing the first.
        // Keep a sole settled request replayable, but never guess between
        // two open requests or two completed ones.
        let mut assigned = parts.parts.iter().filter(|part| part.reviewer == reviewer);
        let mut open = assigned
            .clone()
            .filter(|part| !parts.verdicts.contains_key(&part.part));
        let part = match (open.next(), open.next()) {
            (Some(part), None) => part,
            (None, None) => match (assigned.next(), assigned.next()) {
                (Some(part), None) => part,
                _ => return Err(changed_source()),
            },
            _ => return Err(changed_source()),
        };
        return Ok((
            part.request.clone(),
            part.copy.clone().ok_or_else(changed_source)?,
        ));
    }
    let bound = string(&row.fields, "reviewRequestMessageId").ok_or_else(changed_source)?;
    if string(&row.fields, "reviewerAgentId") != Some(reviewer) {
        return Err(changed_source());
    }
    let copy = row.fields.get("reviewCopy").ok_or_else(changed_source)?;
    Ok((bound.to_owned(), copy.clone()))
}

#[test]
fn windows_record_infers_only_one_open_part_and_preserves_replay() {
    use crate::review::parts::{insert_part, insert_verdict};
    let mut row = StoredRecord {
        id: "task".into(),
        version: 1,
        fields: BTreeMap::from([(
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        )]),
    };
    let copy = |part| JsonValue::Object(BTreeMap::from([("dir".into(), s(part))]));
    for part in ["one", "two"] {
        insert_part(
            &mut row.fields,
            1,
            part,
            "area",
            "rev",
            part,
            Some(&copy(part)),
        )
        .unwrap();
    }
    assert!(windows_review_binding(&row, "rev", None).is_err());
    insert_verdict(&mut row.fields, "one", "PASS", "ok", "rev", "one");
    assert_eq!(
        windows_review_binding(&row, "rev", None).unwrap(),
        ("two".into(), copy("two"))
    );
    assert_eq!(
        windows_review_binding(&row, "rev", Some("one")).unwrap(),
        ("one".into(), copy("one"))
    );
    insert_verdict(&mut row.fields, "two", "PASS", "ok", "rev", "two");
    assert!(windows_review_binding(&row, "rev", None).is_err());
}

/// True when this reviewer's part already settled into the published review
/// of this exact candidate. A part set records one review under the request
/// that completed it, so a repeated record of another part finds that review
/// through the part evidence it published; the review record then replays it
/// or refuses a different verdict.
#[cfg(windows)]
fn settled_part(
    row: &StoredRecord,
    reviewer: &str,
    request: &str,
    candidate: &archive_copy::WindowsReviewCandidate<'_>,
) -> bool {
    use crate::review_assign::lifecycle::{fields, string, unsigned};
    let Some(JsonValue::Array(reviews)) = row.fields.get("reviews") else {
        return false;
    };
    reviews.iter().filter_map(fields).any(|review| {
        unsigned(review, "reportRevision") == Some(candidate.revision)
            && string(review, "reviewedOid") == Some(candidate.tip)
            && review
                .get("partEvidence")
                .and_then(fields)
                .is_some_and(|parts| {
                    parts.values().filter_map(fields).any(|part| {
                        string(part, "reviewer") == Some(reviewer)
                            && string(part, "request") == Some(request)
                    })
                })
    })
}

#[cfg(windows)]
fn validate_windows_review_copy(
    state: &dyn StatePorts,
    store: &dyn wefton_state_ports::store::StorePort,
    row: &StoredRecord,
    reviewer: &str,
    (request, copy): (&str, &JsonValue),
    candidate: &archive_copy::WindowsReviewCandidate<'_>,
    repo: &dyn archive_copy::WindowsCandidateRepo,
) -> Result<ReviewCopy, WeftonError> {
    let revision = crate::review_assign::lifecycle::unsigned(&row.fields, "reportRevision")
        .ok_or_else(changed_source)?;
    if binding::reviewed_oid_for_copy(store, row, copy, reviewer, revision, request)?.as_deref()
        != Some(candidate.tip)
    {
        return Err(changed_source());
    }
    let copy = parse_stored_copy(copy)?;
    let source =
        binding::verify_launch_binding(state, candidate.project, &row.id, &copy, Some(request))?;
    if copy.isolation.directories.len() != 4
        || copy.isolation.directories[2].path != copy.dir
        || copy.isolation.directories[3].path != copy.tmp_dir
    {
        return Err(changed_source());
    }
    validate_isolation(state.filesystem(), &copy.isolation)?;
    let (repo_path, repo_identity) = repo.source();
    if ordinary_path(repo_path) != ordinary_path(&copy.isolation.source) || *repo_identity != source
    {
        return Err(changed_source());
    }
    candidate.require_tip(&repo.resolve_ref()?)?;
    Ok(copy)
}

#[cfg(windows)]
pub struct WindowsReviewSettlement {
    request: String,
    _repo: Box<dyn archive_copy::WindowsCandidateRepo>,
}

#[cfg(windows)]
impl WindowsReviewSettlement {
    pub fn request(&self) -> &str {
        &self.request
    }
}

#[cfg(windows)]
pub fn windows_review_settlement(
    state: &dyn StatePorts,
    project: &str,
    task: &str,
    reviewer: &str,
    expected_request: Option<&str>,
) -> Result<WindowsReviewSettlement, WeftonError> {
    use crate::review_assign::lifecycle::{string, task as task_record};
    let store = state.project_store(project)?;
    let row = task_record(store, project, task)?;
    let source = archive_copy::candidate_report(&row, |id| task_record(store, project, id))?;
    let candidate = archive_copy::WindowsReviewCandidate::from_report(project, &source)?;
    let (request, copy) = windows_review_binding(&row, reviewer, expected_request)?;
    let repo = archive_copy::open_windows_candidate_repo(state, &candidate)?;
    let recorded = store.get(
        crate::review::ledger::REVIEW_RECORDS_COLLECTION,
        &crate::review::loop_sync::stable_review_id(&request),
    )?;
    if let Some(recorded) = recorded {
        if string(&recorded.fields, "reviewedOid") != Some(candidate.tip)
            || string(&recorded.fields, "reviewer_agent_id") != Some(reviewer)
            || crate::review_assign::lifecycle::unsigned(&recorded.fields, "report_revision")
                != crate::review_assign::lifecycle::unsigned(&row.fields, "reportRevision")
        {
            return Err(changed_source());
        }
    } else if !settled_part(&row, reviewer, &request, &candidate) {
        validate_windows_review_copy(
            state,
            store,
            &row,
            reviewer,
            (&request, &copy),
            &candidate,
            repo.as_ref(),
        )?;
    }
    candidate.require_tip(&repo.resolve_ref()?)?;
    Ok(WindowsReviewSettlement {
        request,
        _repo: repo,
    })
}

/// The room one review copy gets when the project says nothing: the disk budget of a
/// space.
pub fn review_copy_max_bytes() -> u64 {
    8 * 1024 * 1024 * 1024
}

pub fn review_copy_stale_ms() -> u64 {
    24 * 60 * 60 * 1000
}

#[cfg(test)]
mod full_disk_tests {
    use super::{full_disk_instead, s};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::filesystem::FilesystemPort;

    struct Space(Option<u64>);

    impl FilesystemPort for Space {
        fn disk_space(&self, _path: &std::path::Path) -> Result<(u64, u64), WeftonError> {
            if self.0 == Some(u64::MAX) {
                return Err(other());
            }
            self.0
                .map(|free| (u64::MAX / 2, free))
                .ok_or_else(|| super::fail(ErrorCode::Unsupported, "no space".into(), Vec::new()))
        }

        fn entry_stat(
            &self,
            _path: &std::path::Path,
        ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
            Err(super::fail(
                ErrorCode::Unsupported,
                "stub".into(),
                Vec::new(),
            ))
        }

        fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
            Err(super::fail(
                ErrorCode::Unsupported,
                "stub".into(),
                Vec::new(),
            ))
        }

        fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
            Err(super::fail(
                ErrorCode::Unsupported,
                "stub".into(),
                Vec::new(),
            ))
        }

        fn checked_path(
            &self,
            _path: &std::path::Path,
            _allow_missing: bool,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
            Err(super::fail(
                ErrorCode::Unsupported,
                "stub".into(),
                Vec::new(),
            ))
        }

        fn acquire(
            &self,
            _request: &wefton_state_ports::filesystem::AcquisitionRequest,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError>
        {
            Err(super::fail(
                ErrorCode::Unsupported,
                "stub".into(),
                Vec::new(),
            ))
        }

        fn allocate_disposable_copy(
            &self,
            _source: &wefton_state_ports::filesystem::AcquisitionRequest,
            _cwd: &std::path::Path,
            _parent: &std::path::Path,
        ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
            Err(super::fail(
                ErrorCode::Unsupported,
                "stub".into(),
                Vec::new(),
            ))
        }
    }

    fn failed(reason: &str) -> WeftonError {
        super::fail(
            ErrorCode::LimitExceeded,
            "fill failed".into(),
            vec![("reason".to_string(), s(reason))],
        )
    }

    fn other() -> WeftonError {
        super::fail(ErrorCode::IoError, "denied".into(), Vec::new())
    }

    fn reason_of(error: &WeftonError) -> Option<&str> {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn a_failed_disk_measurement_does_not_grant_unlimited_room() {
        let dir = std::path::Path::new(".");
        let error = super::copy_free_space(&Space(Some(u64::MAX)), dir).unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError);
        assert!(error.message.contains("denied"));
        assert_eq!(super::copy_free_space(&Space(None), dir).unwrap(), None);
        assert_eq!(
            super::copy_free_space(&Space(Some(7)), dir).unwrap(),
            Some(7)
        );
    }

    #[test]
    fn copy_write_failure_keeps_the_cause_and_disk_classification() {
        let disk = super::CopyDisk {
            fs: &Space(Some(1 << 30)),
            dir: std::path::Path::new("."),
        };
        for what in [
            super::DESCRIPTOR_NAME,
            super::base_manifest::BASE_MANIFEST_NAME,
        ] {
            let map = |error| disk.write_error(std::path::Path::new(what), error);
            let error = map(failed("source_changed"));
            assert_eq!(reason_of(&error), Some("source_changed"));
            assert!(error.message.contains(what) && error.message.contains("fill failed"));
            assert_eq!(
                reason_of(&map(failed("disk_full"))),
                Some("review_copy_no_space")
            );
        }
    }

    #[test]
    fn copy_write_errors_keep_the_name_and_original_reason_after_cleanup() {
        let disk = super::CopyDisk {
            fs: &Space(Some(1 << 30)),
            dir: std::path::Path::new("."),
        };
        for name in [
            super::DESCRIPTOR_NAME,
            super::base_manifest::BASE_MANIFEST_NAME,
            "dir",
            "link",
        ] {
            let path = std::path::Path::new(name);
            let full = disk.write_error(path, failed("disk_full"));
            assert_eq!(reason_of(&full), Some("review_copy_no_space"));
            let error = disk.write_error(path, failed("original_reason"));
            assert_eq!(reason_of(&error), Some("original_reason"));
            assert_eq!(error.code, ErrorCode::LimitExceeded);
            assert!(error.message.contains(name) && error.message.contains("fill failed"));
        }
    }

    #[test]
    fn disk_full_reason_becomes_no_space() {
        let mapped =
            full_disk_instead(&Space(None), std::path::Path::new("."), failed("disk_full"));
        assert_eq!(mapped.code, ErrorCode::LimitExceeded);
        assert_eq!(reason_of(&mapped), Some("review_copy_no_space"));
    }

    #[test]
    fn nearly_no_free_space_becomes_no_space() {
        let mapped = full_disk_instead(&Space(Some(0)), std::path::Path::new("."), other());
        assert_eq!(reason_of(&mapped), Some("review_copy_no_space"));
    }

    #[test]
    fn other_failures_with_room_keep_their_error() {
        let mapped = full_disk_instead(&Space(Some(1 << 30)), std::path::Path::new("."), other());
        assert_eq!(mapped.code, ErrorCode::IoError);
        assert_eq!(reason_of(&mapped), None);
        let mapped = full_disk_instead(&Space(None), std::path::Path::new("."), other());
        assert_eq!(mapped.code, ErrorCode::IoError);
    }
}

#[cfg(test)]
mod tampered_walk_tests {
    use super::*;
    use std::collections::BTreeMap as Map;
    use std::sync::Mutex;
    use wefton_state_ports::filesystem::{
        FilesystemBoundary, LeaseOptions, ListedEntry, ListedKind, OwnedEntry, PinnedEntry,
        RenameDestination,
    };

    struct FakeBoundary {
        dirs: Map<String, Vec<String>>,
        links: Map<String, String>,
        removed: Mutex<Vec<String>>,
    }

    fn ident(kind: EntryKind) -> EntryIdentity {
        EntryIdentity {
            device: 1,
            inode: 1,
            birth_time: std::time::UNIX_EPOCH,
            kind,
        }
    }

    fn key(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }

    impl FilesystemBoundary for FakeBoundary {
        fn identity(&self) -> EntryIdentity {
            ident(EntryKind::Directory)
        }
        fn validate_for_launch(&self) -> Result<(), WeftonError> {
            Ok(())
        }
        fn lease(&self, _: &Path, _: &LeaseOptions) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            unreachable!("tampered walk never leases")
        }
        fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
            let key = key(relative);
            if self.dirs.contains_key(&key) {
                Ok(Some(ident(EntryKind::Directory)))
            } else if self.links.contains_key(&key) {
                Ok(Some(ident(EntryKind::File)))
            } else {
                Ok(None)
            }
        }
        fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
            Ok(self
                .dirs
                .get(&key(relative))
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(PathBuf::from)
                .collect())
        }
        fn list_entries_bounded(
            &self,
            relative: &Path,
            _max_entries: usize,
            _max_name_bytes: usize,
        ) -> Result<Vec<ListedEntry>, WeftonError> {
            Ok(self
                .list(relative)?
                .into_iter()
                .map(|name| {
                    let kind = if self.links.contains_key(&key(&relative.join(&name))) {
                        ListedKind::Symlink
                    } else {
                        ListedKind::Directory
                    };
                    ListedEntry { name, kind }
                })
                .collect())
        }
        fn read(&self, _: &Path) -> Result<Vec<u8>, WeftonError> {
            unreachable!("tampered walk never reads")
        }
        fn create_file(
            &self,
            _: &Path,
            _: &[u8],
            _: u32,
        ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            unreachable!("tampered walk never creates")
        }
        fn create_directory(&self, _: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            unreachable!("tampered walk never creates")
        }
        fn create_private_directory(&self, _: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            unreachable!("tampered walk never creates")
        }
        fn restrict_directory_to_owner(&self, _: &Path) -> Result<(), WeftonError> {
            unreachable!("tampered walk never restricts")
        }
        fn set_read_only(&self, _: &Path, _: bool) -> Result<(), WeftonError> {
            unreachable!("tampered walk never chmods")
        }
        fn read_link(&self, relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
            Ok(self.links.get(&key(relative)).map(PathBuf::from))
        }
        fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), WeftonError> {
            unreachable!("tampered walk never links")
        }
        fn remove_link(&self, relative: &Path) -> Result<(), WeftonError> {
            self.removed.lock().unwrap().push(key(relative));
            Ok(())
        }
        fn remove_tree(&self, _: &Path) -> Result<(), WeftonError> {
            unreachable!("tampered walk never removes trees")
        }
        fn remove_tree_expect(&self, _: &Path, _: &EntryIdentity) -> Result<bool, WeftonError> {
            unreachable!("tampered walk never removes trees")
        }
        fn acquire_owned(
            &self,
            _: &Path,
            _: &EntryIdentity,
            _: &str,
        ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            unreachable!("tampered walk never acquires")
        }
        fn new_child_destination(
            &self,
            _: &Path,
        ) -> Result<Box<dyn RenameDestination>, WeftonError> {
            unreachable!("tampered walk never renames")
        }
        fn close(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
        fn file_mode(&self, _: &Path, _: &EntryIdentity) -> Result<u32, WeftonError> {
            unreachable!("tampered walk never stats modes")
        }
    }

    #[test]
    fn unlink_walk_terminates_on_self_named_directories() {
        let boundary = FakeBoundary {
            dirs: Map::from([
                (String::new(), vec!["work".to_string()]),
                (
                    "work".to_string(),
                    vec!["work".to_string(), "leaf".to_string()],
                ),
                ("work/work".to_string(), vec!["work".to_string()]),
                ("work/work/work".to_string(), Vec::new()),
            ]),
            links: Map::from([("work/leaf".to_string(), "target".to_string())]),
            removed: Mutex::new(Vec::new()),
        };
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            unlink_tampered_leaves_in(&boundary);
            let _ = done_tx.send(boundary.removed.lock().unwrap().clone());
        });
        let removed = done_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("tampered-leaf walk must terminate within 10s on self-named directories");
        assert_eq!(removed, vec!["work/leaf".to_string()]);
    }

    #[cfg(unix)]
    #[test]
    fn linux_normalization_preserves_distinct_names() {
        let expected = Path::new("/root/work/files");
        let backslash = Path::new(r"/root/work\files");
        assert_ne!(lexical_normalize(expected), lexical_normalize(backslash));
    }

    #[test]
    fn windows_path_strings_reach_fixed_point_within_bound() {
        let cases = [
            (r"\\?\C:\foo\bar\", "C:/foo/bar"),
            (r"\\?\UNC\server\share\foo\", "//server/share/foo"),
            (r"\\server\share\foo\bar", "//server/share/foo/bar"),
            ("C:foo\\bar", "C:foo/bar"),
            (r"C:\foo\..\bar", "C:/bar"),
            ("C:/foo\\bar/baz", "C:/foo/bar/baz"),
            (r"C:\foo\.\bar\\", "C:/foo/bar"),
            ("//?/UNC/server/share/foo", "//server/share/foo"),
        ];
        for (input, expected) in cases {
            let mut current = input.to_string();
            let mut fixed = false;
            for _ in 0..8 {
                let next_text = lexical_normalize_text(&current);
                if next_text == current {
                    fixed = true;
                    break;
                }
                current = next_text;
            }
            assert!(
                fixed,
                "normalisation must reach a fixed point within 8 steps: {input}"
            );
            assert_eq!(
                current.replace('\\', "/"),
                expected,
                "normalised form: {input}"
            );
        }
    }
}
