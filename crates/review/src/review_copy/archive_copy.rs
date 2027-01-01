use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

use wefton_contracts::review_wait::{HiddenFact, HiddenKind};
use wefton_execution_ports::process::GitRunPort;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonNumber;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::EntryIdentity;
use wefton_state_ports::filesystem::EntryKind;
use wefton_state_ports::filesystem::FilesystemBoundary;
use wefton_state_ports::filesystem::FilesystemPort;

use super::AUDIT_SEQ;
use super::CreateCopyRequest;
use super::DESCRIPTOR_NAME;
use super::MAX_SYMLINK_HOPS;
use super::REVIEW_COPY_DIRNAME;
use super::REVIEW_COPY_RETAINED_DIRNAME;
use super::ReviewCopies;
use super::ReviewCopy;
use super::WithheldPaths;
use super::acquire_directory;
use super::base_manifest;
use super::binding::{commit_binding, owner_store, reserve_binding};
use super::changed_source;
use super::ensure_contained_directory;
use super::entry_identity;
use super::fail;
use super::fs_walk;
use super::fs_walk::rebase_target;
use super::fs_walk::resolve_link_target;
use super::full_disk_instead;
use super::instructions::{BaseInstructions, ReviewInstructions};
use super::ordinary_path;
use super::required_text;
use super::resolve_path;
use super::s;
use super::scope_error;
use super::too_large;

pub(crate) const MAX_PERMISSION_ENTRIES: usize = 100_000;

pub fn review_copies_with_git(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    project_id: String,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
) -> super::ReviewCopies {
    let mut copies = super::review_copies(state, project_id, clock);
    copies._git = Some(git);
    copies
}

/// Best-effort readonly clear of the half-made envelope, relative to the
/// held parent handle: every open goes through the checked folder, never a
/// re-resolved path. The envelope identity is verified before anything is
/// touched and re-verified as the walk proceeds, so a swap landing mid-walk
/// stops the clear instead of flipping a victim's bits. Symlinks are
/// skipped, failures ignored (removal is attempted regardless).
fn clear_owned_read_only(parent: &dyn FilesystemBoundary, name: &Path, expected: &EntryIdentity) {
    let ours = || parent.stat(name).ok().flatten().as_ref() == Some(expected);
    if !ours() {
        return;
    }
    let mut stack = vec![name.to_path_buf()];
    while let Some(relative) = stack.pop() {
        if !ours() {
            return;
        }
        if matches!(parent.read_link(&relative), Ok(Some(_))) {
            continue;
        }
        let _ = parent.set_read_only(&relative, false);
        let children = parent.list(&relative).unwrap_or_default();
        for child in children {
            if let Some(file_name) = child.file_name() {
                stack.push(relative.join(file_name));
            }
        }
    }
}

/// Quarantine a half-made envelope that resisted removal, through handles:
/// the envelope itself is acquired by identity from the held parent, then
/// renamed into a fresh retained dir. Anything that is not ours (or is gone)
/// is left alone. The data dir is the trust anchor (already pinned by the
/// caller); the retained dir is ensured relative to its held handle.
fn quarantine_owned_envelope(
    parent: &dyn FilesystemBoundary,
    name: &Path,
    expected: &EntryIdentity,
    fs: &dyn FilesystemPort,
    data_dir: &Path,
) {
    let mut owned = match parent.acquire_owned(name, expected, "review-copy-quarantine") {
        Ok(owned) => owned,
        Err(_) => return,
    };
    let data_boundary = match acquire_directory(fs, data_dir) {
        Ok(boundary) => boundary,
        Err(_) => return,
    };
    if ensure_contained_directory(
        data_boundary.as_ref(),
        Path::new(REVIEW_COPY_RETAINED_DIRNAME),
    )
    .is_err()
    {
        let _ = data_boundary.close();
        return;
    }
    let retained = data_dir.join(REVIEW_COPY_RETAINED_DIRNAME);
    let retained_boundary = match acquire_directory(fs, &retained) {
        Ok(boundary) => boundary,
        Err(_) => {
            let _ = data_boundary.close();
            return;
        }
    };
    let _ = data_boundary.close();
    let base = name
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "review-copy".to_string());
    let id = AUDIT_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let destination_name = PathBuf::from(format!("{base}-{id}"));
    let mut destination = match retained_boundary.create_directory(&destination_name) {
        Ok(destination) => destination,
        Err(_) => {
            let _ = retained_boundary.close();
            return;
        }
    };
    let _ = owned.rename(destination.as_mut());
    let _ = retained_boundary.close();
}

/// Remove a half-made copy through the held parent handle: the envelope is
/// opened by name relative to the checked folder and removed only while its
/// identity still matches, so a swap landing after the check cannot redirect
/// the deletion (or the quarantine move) onto a victim. No path is
/// re-resolved here.
fn cleanup_owned_envelope(
    parent: &dyn FilesystemBoundary,
    name: &Path,
    expected: &EntryIdentity,
    fs: &dyn FilesystemPort,
    data_dir: &Path,
) {
    clear_owned_read_only(parent, name, expected);
    // Removed, already gone, or no longer ours (swapped): leave it. Only an
    // error (e.g., leftovers) falls through to quarantine.
    if parent.remove_tree_expect(name, expected).is_err() {
        quarantine_owned_envelope(parent, name, expected, fs, data_dir);
    }
}

fn required_path(value: &Path, name: &str) -> Result<(), WeftonError> {
    if value.as_os_str().is_empty() || value.to_string_lossy().trim().is_empty() {
        return Err(fail(
            ErrorCode::InvalidInput,
            format!("{name} is required"),
            vec![],
        ));
    }
    Ok(())
}

fn legacy_copy_source(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    _request: &CreateCopyRequest,
) -> Result<PathBuf, WeftonError> {
    let work_parent = _request
        .worktree
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let work_name = _request.worktree.file_name().ok_or_else(changed_source)?;
    let work_boundary = acquire_directory(fs, work_parent).map_err(|_| {
        fail(
            ErrorCode::NotFound,
            format!(
                "Review copy worktree not found: {}",
                _request.worktree.display()
            ),
            vec![("reason".to_string(), s("worktree_missing"))],
        )
    })?;
    let work_link = work_boundary.read_link(Path::new(work_name));
    let work_meta = work_boundary.stat(Path::new(work_name));
    work_boundary.close()?;
    if matches!(work_link, Ok(Some(_))) {
        return Err(fail(
            ErrorCode::Forbidden,
            "Review copy refused: worktree is a symlink".to_string(),
            vec![("reason".to_string(), s("source_symlink"))],
        ));
    }
    let work_meta = match work_meta {
        Ok(Some(identity)) => identity,
        _ => {
            return Err(fail(
                ErrorCode::NotFound,
                format!(
                    "Review copy worktree not found: {}",
                    _request.worktree.display()
                ),
                vec![("reason".to_string(), s("worktree_missing"))],
            ));
        }
    };
    if work_meta.kind != EntryKind::Directory {
        return Err(fail(
            ErrorCode::InvalidInput,
            format!(
                "Review copy worktree is not a directory: {}",
                _request.worktree.display()
            ),
            vec![],
        ));
    }
    resolve_path(fs, &_request.worktree, "worktree")
}

pub(crate) fn create_copy_at(
    _copies: &ReviewCopies,
    _request: &CreateCopyRequest,
    oid: Option<&str>,
    request_id: Option<&str>,
    instructions: &ReviewInstructions,
    base_oid: Option<&str>,
) -> Result<ReviewCopy, WeftonError> {
    create_copy(
        _copies,
        _request,
        oid,
        request_id,
        instructions,
        base_oid,
        None,
    )
}

pub(super) struct CopyReplay<'a> {
    pub(super) apply: &'a mut ApplyReviewRepair<'a>,
}

type ApplyReviewRepair<'a> = dyn FnMut(&dyn FilesystemBoundary) -> Result<(), WeftonError> + 'a;

pub(super) fn create_copy(
    _copies: &ReviewCopies,
    _request: &CreateCopyRequest,
    oid: Option<&str>,
    request_id: Option<&str>,
    instructions: &ReviewInstructions,
    base_oid: Option<&str>,
    replay: Option<CopyReplay<'_>>,
) -> Result<ReviewCopy, WeftonError> {
    if _copies._project_id.trim().is_empty() {
        return Err(scope_error());
    }
    required_path(&_request.data_dir, "dataDir")?;
    required_path(&_request.worktree, "worktree")?;
    required_text(&_request.task_id, "task_id")?;
    required_text(&_request.reviewer_agent_id, "reviewer_agent_id")?;
    if _request.max_bytes == 0 || _request.max_bytes > 9_007_199_254_740_991 {
        return Err(fail(
            ErrorCode::InvalidInput,
            "review copy maxBytes must be a positive safe integer".to_string(),
            vec![],
        ));
    }
    #[cfg(not(windows))]
    owner_store(_copies)?;
    #[cfg(windows)]
    let report = owner_store(_copies)?.get("tasks", &_request.task_id)?;
    #[cfg(windows)]
    let report_revision = report
        .as_ref()
        .and_then(|row| crate::review_assign::lifecycle::unsigned(&row.fields, "reportRevision"));
    #[cfg(windows)]
    let source = report
        .as_ref()
        .map(|row| {
            candidate_report(row, |id| {
                crate::review_assign::lifecycle::task(
                    owner_store(_copies)?,
                    &_copies._project_id,
                    id,
                )
            })
        })
        .transpose()?;
    #[cfg(windows)]
    let native = source
        .as_ref()
        .filter(|report| report.fields.contains_key("winCandidate"))
        .map(|report| {
            let candidate = WindowsReviewCandidate::from_report(&_copies._project_id, report)?;
            if report_revision != Some(_request.report_revision)
                || oid != Some(candidate.tip)
                || request_id.is_none()
            {
                return Err(changed_source());
            }
            let open = _copies
                .candidate_opener
                .unwrap_or(open_windows_candidate_repo);
            let repo = open(_copies._state.as_ref(), &candidate)?;
            Ok((candidate, repo))
        })
        .transpose()?;
    let fs = _copies._state.filesystem();
    let bound_root = fs.bound_data_root().map_err(|_| scope_error())?;
    let data_identity = entry_identity(fs, &bound_root).map_err(|_| scope_error())?;
    if data_identity.kind != EntryKind::Directory {
        return Err(scope_error());
    }
    let data_dir = fs.real_path(&_request.data_dir).map_err(|_| {
        fail(
            ErrorCode::Forbidden,
            "Review copy data directory is outside the pinned root".to_string(),
            vec![("reason".to_string(), s("data_dir_mismatch"))],
        )
    })?;
    let data_dir = ordinary_path(&data_dir);
    let requested_identity = entry_identity(fs, &data_dir).map_err(|_| scope_error())?;
    if data_dir.to_str().is_none() {
        return Err(changed_source());
    }
    if requested_identity != data_identity {
        return Err(fail(
            ErrorCode::Forbidden,
            "Review copy data directory is outside the pinned root".to_string(),
            vec![("reason".to_string(), s("data_dir_mismatch"))],
        ));
    }
    let root = data_dir.join(REVIEW_COPY_DIRNAME);
    let data_boundary = acquire_directory(fs, &data_dir)?;
    if data_boundary.identity() != data_identity {
        data_boundary.close()?;
        return Err(scope_error());
    }
    let root_created =
        ensure_contained_directory(data_boundary.as_ref(), Path::new(REVIEW_COPY_DIRNAME));
    let data_closed = data_boundary.close();
    root_created
        .map_err(|error| full_disk_instead(fs, &_request.data_dir, error))
        .map_err(|error| {
            if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "review_copy_no_space")
            {
                return error;
            }
            fail(
                ErrorCode::IoError,
                format!("Review copy root cannot be created: {}", error.message),
                vec![],
            )
        })?;
    data_closed?;
    let root_canon = root.clone();
    let expected_root_identity = entry_identity(fs, &root_canon)?;
    #[cfg(not(windows))]
    let (work_canon, source) = (
        legacy_copy_source(fs, _request)?,
        _request.worktree.as_path(),
    );
    #[cfg(windows)]
    let (work_canon, source) = if let Some((_, repo)) = &native {
        let (source, identity) = repo.source();
        if !source.is_absolute() || &entry_identity(fs, source)? != identity {
            return Err(changed_source());
        }
        (source.to_path_buf(), source)
    } else {
        (
            legacy_copy_source(fs, _request)?,
            _request.worktree.as_path(),
        )
    };
    if work_canon.to_str().is_none() {
        return Err(changed_source());
    }
    #[cfg(not(windows))]
    let native_archive = false;
    #[cfg(windows)]
    let native_archive = native.is_some();
    let default_files;
    let files = if instructions.files.guard.is_some() {
        &instructions.files
    } else {
        default_files = BaseInstructions::guarded(&data_dir, &work_canon)?;
        &default_files
    };
    let fingerprint = files
        .guard
        .as_ref()
        .ok_or_else(changed_source)?
        .0
        .policy_fingerprint();
    let mut pending = reserve_binding(
        _copies,
        _request,
        &data_identity,
        native_archive,
        fingerprint,
    )?;
    let root_boundary = acquire_directory(fs, &root)?;
    if root_boundary.identity() != expected_root_identity {
        root_boundary.close()?;
        return Err(scope_error());
    }
    if root_boundary.stat(Path::new(&pending.name))?.is_some()
        || matches!(
            root_boundary.read_link(Path::new(&pending.name)),
            Ok(Some(_))
        )
    {
        root_boundary.close()?;
        return Err(fail(
            ErrorCode::Conflict,
            "Review copy envelope already exists".to_string(),
            vec![],
        ));
    }
    let envelope = root_canon.join(&pending.name);
    let envelope_owned = root_boundary.create_private_directory(Path::new(&pending.name))?;
    let expected_envelope_identity = envelope_owned.identity();
    drop(envelope_owned);
    // Own the envelope immediately, including every fallible step below. The
    // guard re-acquires the parent and verifies it by identity on the open
    // handle, then removes the envelope only while its identity still
    // matches, so cleanup cannot touch a substituted directory.
    let state = _copies._state.clone();
    let cleanup_root = root_canon.clone();
    let cleanup_name = PathBuf::from(&pending.name);
    let cleanup_data_dir = data_dir.clone();
    let cleanup_root_identity = expected_root_identity.clone();
    let cleanup_envelope_identity = expected_envelope_identity.clone();
    let cleanup = AbortCleanup(Some(Box::new(move || {
        let fs = state.filesystem();
        let parent = match acquire_directory(fs, &cleanup_root) {
            Ok(parent) => parent,
            Err(_) => return,
        };
        if parent.identity() == cleanup_root_identity {
            cleanup_owned_envelope(
                parent.as_ref(),
                &cleanup_name,
                &cleanup_envelope_identity,
                fs,
                &cleanup_data_dir,
            );
        }
        let _ = parent.close();
    })));
    let envelope_name = envelope.file_name().ok_or_else(changed_source)?;
    let copy_relative = Path::new(envelope_name).join("work").join("files");
    let tmp_relative = Path::new(envelope_name).join("scratch").join("files");
    let copy_identity = ensure_contained_directory(root_boundary.as_ref(), &copy_relative)
        .map_err(|error| full_disk_instead(fs, &_request.data_dir, error))
        .and_then(|()| {
            ensure_contained_directory(root_boundary.as_ref(), &tmp_relative)
                .map_err(|error| full_disk_instead(fs, &_request.data_dir, error))
        })
        .and_then(|()| root_boundary.stat(&copy_relative))
        .and_then(|identity| identity.ok_or_else(changed_source));
    let root_closed = root_boundary.close();
    let copy_dir = envelope.join("work").join("files");
    let tmp_dir = envelope.join("scratch").join("files");
    let copy_identity = match (copy_identity, root_closed) {
        (Ok(identity), Ok(())) => identity,
        _ => {
            return Err(fail(
                ErrorCode::IoError,
                "Review copy directory cannot be created".to_string(),
                vec![],
            ));
        }
    };
    // Our repository for this copy: the commit is read through it, never
    // through the worker's git. It lives beside the envelope, never in it,
    // so the envelope stays frozen. A sealed Windows candidate has no
    // worktree git to read and needs none.
    let trust = if native_archive {
        None
    } else {
        if !archive_tree::has_git_dir(fs, &_request.worktree) {
            return Err(not_git_worktree());
        }
        Some(match _copies._git.as_deref() {
            Some(git) => crate::review_repo::ScopedReviewRepo::create_with_git(
                git,
                fs,
                &_request.data_dir,
                &work_canon,
            )?,
            // Without a runner no git call runs, so nothing confines one.
            None => {
                crate::review_repo::ScopedReviewRepo::create(fs, &_request.data_dir, &work_canon)?
            }
        })
    };
    let omitted = std::cell::Cell::new(omit_sample(&WithheldPaths::new()));
    let materialize = || {
        materialize(
            fs,
            _copies,
            _request,
            &work_canon,
            (&copy_dir, &copy_identity),
            oid,
            files,
            trust
                .as_ref()
                .map(|trust| trust.repo())
                .ok_or_else(not_git_worktree)?,
            &omitted,
        )
    };
    #[cfg(windows)]
    let materialize = || {
        if let Some((candidate, repo)) = &native {
            materialize_windows_candidate(
                fs,
                candidate,
                repo.as_ref(),
                (&copy_dir, &copy_identity),
                (&_request.data_dir, _request.max_bytes),
                files,
                &omitted,
            )
        } else {
            materialize()
        }
    };
    let (copied, skipped, commit, _reservation) = materialize()?;
    // Assignment preview only. No replay directory: the launch builds
    // its own material from the descriptor under the scratch lock.
    let scratch = acquire_directory(fs, &tmp_dir)?;
    instructions.write_diff(
        fs,
        &tmp_dir,
        scratch.as_ref(),
        _copies
            ._git
            .as_deref()
            .and_then(|git| trust.as_ref().map(|trust| (git, trust.repo()))),
        _request.max_bytes.saturating_sub(copied),
    )?;
    scratch.close()?;
    let descriptor = fs_walk::descriptor_text_with_commit(
        &envelope,
        &root_canon,
        &work_canon,
        commit.as_deref(),
        base_oid,
    );
    let descriptor_written = (|| {
        let boundary = acquire_directory(fs, &envelope)?;
        let written =
            boundary.create_file(Path::new(DESCRIPTOR_NAME), descriptor.as_bytes(), 0o400);
        let closed = boundary.close();
        written?;
        closed
    })();
    let disk = super::CopyDisk { fs, dir: &data_dir };
    descriptor_written.map_err(|error| disk.write_error(Path::new(DESCRIPTOR_NAME), error))?;
    base_manifest::write_base_manifest(fs, &envelope, &copy_dir, &work_canon, _request.max_bytes)
        .map_err(|error| disk.write_error(Path::new(base_manifest::BASE_MANIFEST_NAME), error))?;
    if let Some(replay) = replay {
        let work = acquire_directory(fs, &copy_dir)?;
        if work.identity() != copy_identity {
            return Err(changed_source());
        }
        (replay.apply)(work.as_ref()).map_err(|error| full_disk_instead(fs, &copy_dir, error))?;
        work.close()?;
    }
    let identities = (|| {
        Ok::<_, WeftonError>((
            entry_identity(fs, &root_canon)?,
            entry_identity(fs, &envelope)?,
            entry_identity(fs, source)?,
        ))
    })();
    let (root_identity, envelope_identity, source_identity) = identities?;
    if fs.bound_data_root()? != bound_root
        || entry_identity(fs, &bound_root)? != data_identity
        || entry_identity(fs, &data_dir)? != data_identity
        || root_identity != expected_root_identity
        || envelope_identity != expected_envelope_identity
    {
        return Err(scope_error());
    }
    let created_at = envelope_identity.birth_time;
    let directories = vec![
        crate::review_isolation::IsolationDirectory {
            path: root_canon.clone(),
            identity: root_identity,
        },
        crate::review_isolation::IsolationDirectory {
            path: envelope.clone(),
            identity: envelope_identity,
        },
    ];
    #[cfg(windows)]
    let directories = {
        let mut directories = directories;
        if let Some((candidate, repo)) = &native {
            if &source_identity != repo.source().1
                || entry_identity(fs, &copy_dir)? != copy_identity
            {
                return Err(changed_source());
            }
            candidate.require_tip(&repo.resolve_ref()?)?;
            directories.extend([
                crate::review_isolation::IsolationDirectory {
                    path: copy_dir.clone(),
                    identity: copy_identity.clone(),
                },
                crate::review_isolation::IsolationDirectory {
                    path: tmp_dir.clone(),
                    identity: entry_identity(fs, &tmp_dir)?,
                },
            ]);
        }
        directories
    };
    let copy = crate::review_copy::ReviewCopy {
        dir: copy_dir,
        tmp_dir,
        root_dir: envelope.clone(),
        isolation: crate::review_isolation::ReviewIsolation {
            directories,
            source: work_canon,
            source_identity,
            mount: None,
        },
        created_at,
        skipped_symlinks: skipped
            .iter()
            .map(|entry| entry.split('\0').next().unwrap_or(entry).to_string())
            .collect(),
        left_out: skipped,
        omitted: Some(omitted.into_inner()),
        copied_bytes: copied,
        reviewer_agent_id: _request.reviewer_agent_id.clone(),
        report_revision: _request.report_revision,
        patch_base: None,
    };
    crate::review_assign::instruction_files::require_policy(&bound_root, Some(fingerprint))?;
    commit_binding(
        _copies,
        &mut pending,
        &copy,
        &copy_identity,
        &descriptor,
        commit.as_deref(),
        request_id,
    )?;
    owner_store(_copies)?.after_commit(Box::new(move || cleanup.disarm()));
    Ok(copy)
}

// Dropping an uncommitted action undoes just the private envelope we created.
struct AbortCleanup(Option<Box<dyn FnOnce()>>);
impl AbortCleanup {
    fn disarm(mut self) {
        self.0.take();
    }
}
impl Drop for AbortCleanup {
    fn drop(&mut self) {
        if let Some(action) = self.0.take() {
            action()
        }
    }
}

fn git_failed(operation: &str, exit_code: i32) -> WeftonError {
    fail(
        ErrorCode::IoError,
        format!(
            "Review copy git {operation} failed with exit {exit_code} / 審查副本 git {operation} 失敗，結束碼 {exit_code}"
        ),
        vec![("reason".to_string(), s("git_command_failed"))],
    )
}

fn git_unavailable(detail: &str) -> WeftonError {
    let short: String = detail.chars().take(200).collect();
    fail(
        ErrorCode::IoError,
        format!(
            "Review copy git command unavailable ({short}) / 審查副本 git 指令無法使用（{short}）"
        ),
        vec![("reason".to_string(), s("git_command_failed"))],
    )
}

/// The omission fact: the first eight in tree order with their true
/// kinds, and the true counts of all.
fn omit_sample(withheld: &WithheldPaths) -> HiddenFact {
    let mut paths = Vec::new();
    let (mut own, mut builtin) = (0, 0);
    for (path, kind) in withheld {
        match kind {
            Some(HiddenKind::OwnRule) => own += 1,
            Some(HiddenKind::BuiltInRule) => builtin += 1,
            _ => {}
        }
        if paths.len() < 8
            && let Some(kind) = kind
        {
            paths.push((path.clone(), *kind));
        }
    }
    HiddenFact {
        paths,
        total: withheld.len(),
        own_total: own,
        builtin_total: builtin,
    }
}

fn archive_invalid() -> WeftonError {
    fail(
        ErrorCode::IoError,
        "Review copy archive is invalid / 審查副本封存檔無效".to_string(),
        vec![("reason".to_string(), s("archive_invalid"))],
    )
}

fn readonly_failed() -> WeftonError {
    fail(
        ErrorCode::IoError,
        "Review copy read-only enforcement failed / 審查副本唯讀設定失敗".to_string(),
        vec![("reason".to_string(), s("readonly_failed"))],
    )
}

fn clear_failed(unrestored: usize, path: &str) -> WeftonError {
    fail(
        ErrorCode::IoError,
        format!(
            "Review copy read-only clear failed with {unrestored} entries still writable at {path} / 審查副本唯讀清除失敗，{unrestored} 個項目仍可寫入於 {path}"
        ),
        vec![
            ("reason".to_string(), s("readonly_clear_failed")),
            (
                "unrestored".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(unrestored as u64)),
            ),
        ],
    )
}

fn no_git_runner() -> WeftonError {
    fail(
        ErrorCode::InvalidInput,
        "Review copy needs a git runner to archive the reviewed commit / 審查副本需要 git 執行器才能封存審查的提交".to_string(),
        vec![("reason".to_string(), s("git_runner_unavailable"))],
    )
}

fn not_git_worktree() -> WeftonError {
    fail(
        ErrorCode::InvalidInput,
        "Review copy worktree is not a git checkout / 審查副本工作區不是 git 儲存庫".to_string(),
        vec![("reason".to_string(), s("worktree_not_git"))],
    )
}

fn valid_commit(text: &str) -> bool {
    (40..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn recorded_commit(copies: &ReviewCopies, task_id: &str) -> Result<Option<String>, WeftonError> {
    let store = owner_store(copies)?;
    let record = store.get("tasks", task_id)?;
    let Some(record) = record else {
        return Ok(None);
    };
    let Some(JsonValue::Array(reviews)) = record.fields.get("reviews") else {
        return Ok(None);
    };
    let mut commit = None;
    for review in reviews {
        let JsonValue::Object(review) = review else {
            continue;
        };
        let Some(JsonValue::Object(artifact)) = review.get("artifact") else {
            continue;
        };
        let format_two = match artifact.get("format") {
            Some(JsonValue::Number(JsonNumber::Signed(2)))
            | Some(JsonValue::Number(JsonNumber::Unsigned(2))) => true,
            Some(JsonValue::Number(JsonNumber::Float(value))) => *value == 2.0,
            _ => false,
        };
        if !format_two {
            continue;
        }
        if let Some(JsonValue::String(head)) = artifact.get("head")
            && valid_commit(head)
        {
            commit = Some(head.clone());
        }
    }
    Ok(commit)
}

/// Materialize a reported repair into a host-owned directory for checks.
/// The copy shows what the worker's place shows; the second answer names
/// the red-listed files whose content it hides, with whether the person's
/// own list hides them, so the run can say them back.
pub(crate) fn check_snapshot(
    fs: &dyn FilesystemPort,
    git: &dyn GitRunPort,
    data: &Path,
    worker: &Path,
    tip: &str,
) -> Result<(crate::review_repo::ScopedReviewRepo, Vec<(String, bool)>), WeftonError> {
    let trust = crate::review_repo::ScopedReviewRepo::create_with_git(git, fs, data, worker)?;
    let snapshot = trust.repo().dir().join("wt");
    let identity = entry_identity(fs, &snapshot)?;
    // The reads run in our repository, made by wefton alone.
    let made = wefton_foundation::git_repo::GitRepo::wefton_made();
    let mut reader =
        |args: &[&str],
         input: Option<&mut wefton_execution_ports::process::GitInput<'_>>,
         read: &mut wefton_execution_ports::process::GitReader<'_>| {
            streamed(git, trust.repo(), args, input, read, &made)
        };
    let (_, _, withheld, _) = from_git::copy_commit(
        fs,
        &mut reader,
        &from_git::Commit {
            oid: tip,
            data_dir: data,
            source: worker,
        },
        (&snapshot, &identity),
        super::review_copy_max_bytes(),
        None,
        true,
    )?;
    // Whether the person's own list hides each withheld file: judged again
    // against the built-in catalogue alone, where the own list is absent.
    use wefton_code_index::exclusions::{ExclusionConfig, ExclusionEngine};
    let catalogue = ExclusionEngine::compile(&ExclusionConfig {
        data_dir: Some(data.to_path_buf()),
        catalogue_only: true,
        ..Default::default()
    })?;
    let canon = worker.canonicalize().unwrap_or_else(|_| worker.into());
    let owned = withheld
        .into_iter()
        .map(|(path, _)| {
            let own = catalogue.red_verdict(worker, &canon, &path).is_none();
            (path, own)
        })
        .collect();
    Ok((trust, owned))
}

/// Run git in our repository, feeding it `input`, and give its output to `read`.
fn streamed(
    git: &dyn GitRunPort,
    repo: &crate::review_repo::ReviewRepo,
    args: &[&str],
    input: Option<&mut wefton_execution_ports::process::GitInput<'_>>,
    read: &mut wefton_execution_ports::process::GitReader<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), WeftonError> {
    streamed_in(
        git,
        repo.dir(),
        args,
        &repo.argv(args),
        &repo.env(),
        input,
        read,
        whose,
    )
}

/// Run git in `folder` with exactly `argv`; `args` names the command in an error.
#[allow(clippy::too_many_arguments)]
fn streamed_in(
    git: &dyn GitRunPort,
    folder: &Path,
    args: &[&str],
    argv: &[String],
    env: &std::collections::BTreeMap<String, String>,
    input: Option<&mut wefton_execution_ports::process::GitInput<'_>>,
    read: &mut wefton_execution_ports::process::GitReader<'_>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), WeftonError> {
    let command = args.first().copied().unwrap_or("?");
    let mut refused = None;
    let output = git.read_git(
        folder,
        argv,
        env,
        input,
        &mut |out| read(out).inspect_err(|error| refused = Some(error.clone())),
        whose,
    );
    match output {
        Ok(output) if output.exit_code == 0 => Ok(()),
        Ok(output) => Err(git_failed(command, output.exit_code)),
        // The reader's own refusal is already in words for the person.
        Err(error) if refused.as_ref() == Some(&error) => Err(error),
        Err(error) => Err(git_unavailable(&error.message)),
    }
}

/// Write the files that `HEAD` holds in `folder`, a folder of the person's
/// repository, into the empty folder `destination`: nothing git does not
/// track, no `.git`, no filter of the repository.
pub fn export_head(
    fs: &dyn FilesystemPort,
    git: &dyn GitRunPort,
    data_dir: &Path,
    folder: &Path,
    destination: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), WeftonError> {
    let tree = run_git(
        git,
        folder,
        &[],
        &["rev-parse", "--verify", "HEAD:./"],
        whose,
    )?;
    let tree = String::from_utf8(tree).map_err(|_| archive_invalid())?;
    let tree = tree.trim();
    if !valid_commit(tree) {
        return Err(archive_invalid());
    }
    from_git::copy_commit(
        fs,
        &mut |args, input, read| {
            let argv: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
            let env = [("GIT_NO_REPLACE_OBJECTS".into(), "1".into())].into();
            streamed_in(git, folder, args, &argv, &env, input, read, whose)
        },
        &from_git::Commit {
            oid: tree,
            data_dir,
            source: folder,
        },
        (destination, &entry_identity(fs, destination)?),
        super::review_copy_max_bytes(),
        Some(&BaseInstructions::whole_commit()),
        false,
    )
    .map(|_| ())
}

fn run_git(
    runner: &dyn GitRunPort,
    cwd: &Path,
    git_options: &[&str],
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<u8>, WeftonError> {
    let argv = wefton_execution_ports::process::review_git_argv(
        &git_options.iter().chain(args).copied().collect::<Vec<_>>(),
    );
    let output = runner
        .run_git(cwd, &argv, &Default::default(), None, whose)
        .map_err(|error| git_unavailable(&error.message))?;
    if output.exit_code != 0 {
        return Err(git_failed(
            args.first().copied().unwrap_or("?"),
            output.exit_code,
        ));
    }
    Ok(output.stdout)
}

#[cfg(any(windows, test))]
#[path = "windows_candidate.rs"]
mod windows_candidate;
#[cfg(any(windows, test))]
pub use windows_candidate::*;
fn worktree_head_git(
    runner: &dyn GitRunPort,
    work_canon: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<String, WeftonError> {
    let stdout = run_git(
        runner,
        work_canon,
        &[],
        &["rev-parse", "--verify", "HEAD^{commit}"],
        whose,
    )?;
    let head = String::from_utf8(stdout).map_err(|_| archive_invalid())?;
    let head = head.trim().to_string();
    if valid_commit(&head) {
        Ok(head)
    } else {
        Err(archive_invalid())
    }
}

#[path = "archive_tree.rs"]
mod archive_tree;
#[path = "from_git.rs"]
pub(crate) mod from_git;
#[path = "object_id.rs"]
mod object_id;
pub(crate) use archive_tree::*;
#[cfg(test)]
#[path = "archive_copy_tests.rs"]
mod tests;

#[cfg(test)]
mod winlift_review {
    use super::*;

    const PROJECT: &str = "project_00000000000000000000000000000001";
    const TASK: &str = "task_00000000000000000000000000000002";
    const AGENT: &str = "agent_00000000000000000000000000000003";
    const BASE: &str = "0123456789012345678901234567890123456789";
    const TIP: &str = "1234567890123456789012345678901234567890";

    fn report() -> wefton_state_ports::store::StoredRecord {
        use crate::review_assign::lifecycle::number;
        let witness = [
            ("projectId".into(), s(PROJECT)),
            ("taskId".into(), s(TASK)),
            ("agentId".into(), s(AGENT)),
            ("reportRevision".into(), number(2)),
            ("base".into(), s(BASE)),
            ("tip".into(), s(TIP)),
            (
                "ref".into(),
                s(&format!("refs/wefton/candidates/{PROJECT}/{TASK}/r2")),
            ),
            ("repoIdentity".into(), s("fixture repo identity")),
            ("ownerEpoch".into(), number(1)),
        ]
        .into();
        wefton_state_ports::store::StoredRecord {
            id: TASK.into(),
            version: 1,
            fields: [
                ("projectId".into(), s(PROJECT)),
                ("assignee".into(), s(AGENT)),
                ("reportRevision".into(), number(2)),
                ("base".into(), s(BASE)),
                ("tip".into(), s(TIP)),
                ("winCandidate".into(), JsonValue::Object(witness)),
            ]
            .into(),
        }
    }

    #[test]
    fn second_look_windows_candidate_binds_original_report_and_private_request() {
        use crate::review_assign::lifecycle::number;
        let mut original = report();
        let mut sample = original.clone();
        sample.id = "task_00000000000000000000000000000004".into();
        sample.fields.remove("winCandidate");
        sample.fields.insert("reportRevision".into(), number(1));
        sample.fields.insert("second_look_of".into(), s(TASK));
        sample.fields.insert("sampleReview".into(), s("pass-id"));
        original.fields.insert(
            "reviews".into(),
            JsonValue::Array(vec![JsonValue::Object(
                [
                    ("id".into(), s("pass-id")),
                    ("reportRevision".into(), number(2)),
                    ("verdict".into(), s("PASS")),
                    ("reviewedOid".into(), s(TIP)),
                ]
                .into(),
            )]),
        );
        let source = candidate_report(&sample, |id| {
            assert_eq!(id, TASK);
            Ok(original.clone())
        })
        .unwrap();
        let candidate = WindowsReviewCandidate::from_report(PROJECT, &source).unwrap();
        assert_eq!(candidate.task, TASK);
        assert_eq!(candidate.revision, 2);
        for key in [
            "tip",
            "sampleReview",
            "base",
            "assignee",
            "projectId",
            "second_look_of",
        ] {
            let mut moved = sample.clone();
            moved.fields.insert(key.into(), s("changed"));
            assert!(
                candidate_report(&moved, |_| Ok(original.clone())).is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn witness_rejects_mismatch_and_moved_ref() {
        let current = report();
        let candidate = WindowsReviewCandidate::from_report(PROJECT, &current).unwrap();
        assert_eq!(candidate.tip, TIP);
        assert_eq!(candidate.revision, 2);
        assert!(candidate.require_tip(TIP).is_ok());
        assert_eq!(
            candidate
                .require_tip(BASE)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&s("windows_review_candidate_stale")),
        );

        for key in [
            "taskId",
            "projectId",
            "agentId",
            "reportRevision",
            "base",
            "tip",
            "ref",
            "repoIdentity",
            "ownerEpoch",
        ] {
            let mut current = report();
            let Some(JsonValue::Object(witness)) = current.fields.get_mut("winCandidate") else {
                panic!("fixture has witness");
            };
            witness.insert(key.into(), JsonValue::Null);
            assert!(
                WindowsReviewCandidate::from_report(PROJECT, &current).is_err(),
                "{key}"
            );
        }
        let mut current = report();
        current.fields.remove("winCandidate");
        assert!(WindowsReviewCandidate::from_report(PROJECT, &current).is_err());
    }

    #[test]
    fn sealed_base_is_required_without_a_legacy_task_base() {
        let mut current = report();
        current.fields.remove("base");
        let candidate = WindowsReviewCandidate::from_report(PROJECT, &current)
            .expect("a G9 report carries the base in the sealed candidate");
        assert_eq!(candidate.base, BASE);
        current.fields.insert("base".into(), s(TIP));
        assert!(WindowsReviewCandidate::from_report(PROJECT, &current).is_err());
    }

    #[test]
    fn archive_names_keep_spaces_but_refuse_git_metadata_and_traversal() {
        assert_eq!(
            tar_relative(b"path with spaces/fixture.txt").as_deref(),
            Some("path with spaces/fixture.txt")
        );
        for path in [
            ".git/config",
            ".Git/config",
            ".git./config",
            ".git /hooks/sample",
            "git~1/config",
            "../writer-token",
            "x/../writer-token",
            "/absolute/path",
        ] {
            assert!(tar_relative(path.as_bytes()).is_none(), "{path}");
        }
        // `:` and `\` are ordinary on Linux; Windows forbids them in a name.
        #[cfg(not(windows))]
        for path in [
            "stamped:12:30.txt",
            "back\\slash.txt",
            "C:/writer-token",
            "dir/a:b/c\\d.txt",
        ] {
            assert_eq!(
                tar_relative(path.as_bytes()).as_deref(),
                Some(path),
                "{path}"
            );
        }
        #[cfg(windows)]
        for path in ["stamped:12:30.txt", "back\\slash.txt", "C:/writer-token"] {
            assert!(tar_relative(path.as_bytes()).is_none(), "{path}");
        }
    }
    #[test]
    fn committed_link_cannot_resolve_outside_the_archive_tree() {
        let files = BTreeSet::from(["safe.txt".into()]);
        let dirs = BTreeSet::new();
        let links = BTreeMap::new();
        let host_repo = Path::new("sealed repository");
        assert_eq!(
            resolve_commit_link(&files, &dirs, &links, "", Path::new("safe.txt"), host_repo),
            Some(("safe.txt".into(), false)),
        );
        assert_eq!(
            resolve_commit_link(
                &files,
                &dirs,
                &links,
                "",
                Path::new("../writer-token"),
                host_repo
            ),
            None,
        );
    }
}
