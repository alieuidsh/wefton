use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendProbeRequest, BackendProbeStatus,
    EnforcementCapabilityLevel, PlatformDeadline, PlatformScope,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemBoundary, PathRefusal};

const MOUNTINFO_CAPABILITY: &str = "host.mountinfo";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountRow {
    pub device: String,
    pub root: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountCoordinate {
    pub device: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolationDirectory {
    pub path: std::path::PathBuf,
    pub identity: wefton_state_ports::filesystem::EntryIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewIsolation {
    pub directories: Vec<crate::review_isolation::IsolationDirectory>,
    pub source: std::path::PathBuf,
    pub source_identity: wefton_state_ports::filesystem::EntryIdentity,
    pub mount: Option<crate::review_isolation::MountCoordinate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolationContext {
    pub data_dir: std::path::PathBuf,
    pub root_dir: std::path::PathBuf,
    pub copy_dir: std::path::PathBuf,
    pub tmp_dir: std::path::PathBuf,
    pub worktree: std::path::PathBuf,
}

#[derive(Clone)]
pub struct ReviewIsolationChecks {
    _filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
}

pub fn review_isolation_checks(
    _filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
) -> crate::review_isolation::ReviewIsolationChecks {
    ReviewIsolationChecks {
        _filesystem,
        _backend,
    }
}

pub fn parse_mount_rows(
    mount_info: &str,
) -> Result<Vec<crate::review_isolation::MountRow>, wefton_foundation::core_error::WeftonError> {
    if mount_info.trim().is_empty() {
        return Err(isolation_forbidden("cannot validate host mount table"));
    }
    let mut rows = Vec::new();
    for (index, line) in mount_info.trim().lines().enumerate() {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        let separator = fields.iter().position(|field| *field == "-");
        let valid_device = fields
            .get(2)
            .and_then(|device| device.split_once(':'))
            .is_some_and(|(major, minor)| {
                !major.is_empty()
                    && !minor.is_empty()
                    && major.bytes().all(|byte| byte.is_ascii_digit())
                    && minor.bytes().all(|byte| byte.is_ascii_digit())
            });

        let valid_root = fields.get(3).is_some_and(|root| {
            root.starts_with('/')
                || (separator.and_then(|index| fields.get(index + 1)) == Some(&"nsfs")
                    && namespace_root(root))
        });
        let valid = fields.len() >= 10
            && separator.is_some_and(|index| index >= 6 && index + 3 < fields.len())
            && fields[0].parse::<u64>().is_ok()
            && fields[1].parse::<u64>().is_ok()
            && valid_device
            && valid_root
            && fields[4].starts_with('/');
        if !valid {
            return Err(isolation_forbidden(&format!(
                "cannot validate host mount table at row {}",
                index + 1,
            )));
        }
        rows.push(MountRow {
            device: fields[2].to_string(),
            root: decode_mount_field(fields[3]),
            path: decode_mount_field(fields[4]),
        });
    }
    Ok(rows)
}

fn namespace_root(root: &str) -> bool {
    root.split_once(":[").is_some_and(|(namespace, inode)| {
        !namespace.is_empty()
            && namespace.bytes().all(|byte| byte.is_ascii_lowercase())
            && inode.strip_suffix(']').is_some_and(|inode| {
                !inode.is_empty() && inode.bytes().all(|byte| byte.is_ascii_digit())
            })
    })
}

pub fn capture_review_isolation(
    checks: &crate::review_isolation::ReviewIsolationChecks,
    context: &crate::review_isolation::IsolationContext,
) -> Result<crate::review_isolation::ReviewIsolation, wefton_foundation::core_error::WeftonError> {
    let rows = mount_rows(checks, &[&context.root_dir, &context.worktree])?;
    let isolation = build_isolation_record(checks, context, &rows)?;
    assert_review_copy_isolation(checks, context, &isolation)?;
    Ok(isolation)
}

pub fn assert_review_copy_isolation(
    checks: &crate::review_isolation::ReviewIsolationChecks,
    context: &crate::review_isolation::IsolationContext,
    isolation: &crate::review_isolation::ReviewIsolation,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    validate_review_layout(checks, context, isolation)?;
    validate_review_mounts(checks, context, false)?;
    let worker_files = worker_file_identities(checks, &context.data_dir, &context.worktree)?;
    scan_writable_tree(checks, &context.data_dir, &context.copy_dir, &worker_files)?;
    scan_writable_tree(checks, &context.data_dir, &context.tmp_dir, &worker_files)
}

pub(crate) fn validate_review_launch(
    checks: &ReviewIsolationChecks,
    context: &IsolationContext,
) -> Result<(), WeftonError> {
    // The host materializes and validates the commit before publishing its
    // binding. Guest-created content has no bearing on a later launch.
    validate_review_mounts(checks, context, true)
}

fn validate_review_mounts(
    checks: &ReviewIsolationChecks,
    context: &IsolationContext,
    named_refusals: bool,
) -> Result<(), WeftonError> {
    if paths_overlap_paths(&context.root_dir, &context.worktree) {
        return Err(isolation_forbidden(
            "review paths overlap or alias the worker tree",
        ));
    }
    let rows = mount_rows(checks, &[&context.root_dir, &context.worktree])?;
    if let Some(row) = rows
        .iter()
        .find(|row| path_within(&context.root_dir, Path::new(&row.path)))
    {
        let error = isolation_forbidden("mount inside review envelope");
        if named_refusals {
            let boundary = if path_within(&context.tmp_dir, Path::new(&row.path)) {
                &context.tmp_dir
            } else if path_within(&context.copy_dir, Path::new(&row.path)) {
                &context.copy_dir
            } else {
                &context.root_dir
            };
            return Err(PathRefusal::Mount.at(boundary));
        }
        return Err(error);
    }
    let review = coordinate(&context.root_dir, &rows)?;
    let worker = worker_mount_refs(&context.worktree, &rows)?;
    if worker
        .iter()
        .any(|item| item.device == review.device && mount_paths_overlap(&item.path, &review.path))
    {
        if named_refusals {
            return Err(PathRefusal::Mount.at(&context.root_dir));
        }
        return Err(isolation_forbidden("bind mount aliases the worker tree"));
    }
    Ok(())
}

pub fn assert_review_removal_isolation(
    checks: &crate::review_isolation::ReviewIsolationChecks,
    context: &crate::review_isolation::IsolationContext,
    isolation: &crate::review_isolation::ReviewIsolation,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let copies_root = context.data_dir.join("review-copies");
    if context.root_dir.parent() != Some(copies_root.as_path()) || isolation.directories.len() != 6
    {
        return Err(isolation_forbidden("missing cleanup envelope identities"));
    }
    let keep = [copies_root.as_path(), context.root_dir.as_path()];
    for (index, path) in keep.iter().enumerate() {
        let saved = &isolation.directories[index];
        let live = entry_identity(checks, path)?;
        if live.kind != EntryKind::Directory || saved.path != *path || saved.identity != live {
            return Err(isolation_forbidden("cleanup envelope was replaced"));
        }
    }
    assert_no_review_mounts(checks, &context.root_dir)?;
    let rows = mount_rows(checks, &[&context.root_dir, &context.worktree])?;
    let current = Some(coordinate(&context.root_dir, &rows)?);
    if current != isolation.mount {
        return Err(isolation_forbidden("cleanup ancestor mount changed"));
    }
    Ok(())
}

pub fn assert_no_review_mounts(
    checks: &crate::review_isolation::ReviewIsolationChecks,
    path: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let rows = mount_rows(checks, &[path])?;
    coordinate(path, &rows)?;
    if rows
        .iter()
        .any(|row| path_within(path, Path::new(&row.path)))
    {
        return Err(isolation_forbidden("mount inside review envelope"));
    }
    Ok(())
}

fn decode_mount_field(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let mut digits = String::new();
            for _ in 0..3 {
                if let Some(digit) = chars.peek() {
                    digits.push(*digit);
                    chars.next();
                }
            }
            if digits.len() == 3
                && digits.chars().all(|d| ('0'..='7').contains(&d))
                && let Ok(value) = u8::from_str_radix(&digits, 8)
            {
                out.push(char::from(value));
                continue;
            }
            out.push('\\');
            out.push_str(&digits);
        } else {
            out.push(ch);
        }
    }
    out
}

fn isolation_forbidden(why: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("review_copy_isolation".to_string()),
    );
    wefton_error(
        ErrorCode::Forbidden,
        &format!("review_copy_isolation: {why}"),
        &details,
        &held_value_registry(),
    )
}

fn isolation_unsupported(message: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        ErrorCode::Unsupported,
        message,
        &details,
        &held_value_registry(),
    )
}

fn path_within(root: &Path, path: &Path) -> bool {
    let mut root_it = root.components().peekable();
    let mut path_it = path.components().peekable();
    loop {
        match (root_it.next(), path_it.next()) {
            (Some(Component::ParentDir), _) | (_, Some(Component::ParentDir)) => return false,
            (Some(Component::CurDir), _) => {}
            (_, Some(Component::CurDir)) => {}
            (Some(root_comp), Some(path_comp)) if root_comp == path_comp => {}
            (None, Some(Component::Normal(_))) | (None, Some(Component::RootDir)) => return true,
            (Some(_), None) => return false,
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn mount_paths_overlap(a: &str, b: &str) -> bool {
    path_within(Path::new(a), Path::new(b)) || path_within(Path::new(b), Path::new(a))
}

fn coordinate(path: &Path, rows: &[MountRow]) -> Result<MountCoordinate, WeftonError> {
    let mut candidates: Vec<&MountRow> = rows
        .iter()
        .filter(|row| path_within(Path::new(&row.path), path))
        .collect();
    candidates.sort_by_key(|row| std::cmp::Reverse(row.path.len()));
    let mount = candidates
        .first()
        .ok_or_else(|| isolation_forbidden("cannot resolve host mount source"))?;
    if candidates.len() > 1 && candidates[1].path.len() == mount.path.len() {
        return Err(isolation_forbidden("ambiguous stacked mount sources"));
    }
    let rel = path.strip_prefix(Path::new(&mount.path)).unwrap_or(path);
    let rel_posix = rel.to_string_lossy().replace('\\', "/");
    let joined = if rel_posix.is_empty() {
        mount.root.clone()
    } else {
        format!("{}/{}", mount.root.trim_end_matches('/'), rel_posix)
    };
    Ok(MountCoordinate {
        device: mount.device.clone(),
        path: joined,
    })
}

fn mount_rows(
    checks: &ReviewIsolationChecks,
    paths: &[&Path],
) -> Result<Vec<MountRow>, WeftonError> {
    let text = read_mount_table(checks, paths)?;
    let text = text
        .strip_prefix("sha256:")
        .and_then(|s| s.split_once('\n').map(|(_, rows)| rows))
        .unwrap_or(&text);
    if text.trim().is_empty() {
        return Err(isolation_unsupported(
            "/proc mount table is unavailable on this platform",
            "mountinfo_unavailable",
        ));
    }
    let rows = parse_mount_rows(text)?;
    if rows.is_empty() {
        return Err(isolation_unsupported(
            "/proc mount table is unavailable on this platform",
            "mountinfo_unavailable",
        ));
    }
    Ok(rows)
}

fn read_mount_table(
    checks: &ReviewIsolationChecks,
    paths: &[&Path],
) -> Result<String, WeftonError> {
    let paths = paths
        .iter()
        .map(|p| {
            p.to_str()
                .filter(|s| !s.contains('\n'))
                .ok_or_else(|| isolation_forbidden("invalid mount paths / 掛載路徑無效"))
        })
        .collect::<Result<Vec<_>, _>>()?
        .join("\n");
    let request = BackendProbeRequest {
        interface_revision: "IF-isolation-backend".to_string(),
        schema_version: 1,
        request_id: "review-mountinfo".to_string(),
        scope: PlatformScope {
            os: "linux".to_string(),
            user_identity: "review".to_string(),
            data_dir_identity: "review".to_string(),
            project_id: None,
        },
        reason_code: "review.mountinfo".to_string(),
        required_capabilities: vec![MOUNTINFO_CAPABILITY.to_string()],
        integration_identity: BackendIntegrationIdentity {
            backend_id: "review".to_string(),
            sdk_or_helper_version: paths,
            policy_contract_version: "1".to_string(),
        },
        deadline: PlatformDeadline {
            operation_id: "review-mountinfo".to_string(),
            phase: "probe".to_string(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
        cancel_ref: "review-mountinfo".to_string(),
    };
    let result = checks._backend.probe(&request)?;
    match result.status {
        BackendProbeStatus::Unsupported => Err(isolation_unsupported(
            "/proc mount table is unavailable on this platform",
            "mountinfo_unavailable",
        )),
        BackendProbeStatus::Unconfirmed => Err(isolation_unsupported(
            "mount table probe is unconfirmed",
            "mountinfo_unconfirmed",
        )),
        BackendProbeStatus::Supported => {
            let evidence = result
                .capabilities
                .iter()
                .find(|cap| {
                    cap.name == MOUNTINFO_CAPABILITY
                        && cap.level == EnforcementCapabilityLevel::Native
                })
                .map(|cap| cap.evidence_ref.clone())
                .ok_or_else(|| {
                    isolation_unsupported(
                        "/proc mount table is unavailable on this platform",
                        "mountinfo_unavailable",
                    )
                })?;
            Ok(evidence)
        }
    }
}

fn entry_identity(
    checks: &ReviewIsolationChecks,
    path: &Path,
) -> Result<EntryIdentity, WeftonError> {
    let pinned = checks._filesystem.checked_path(path, false)?;
    let identity = pinned
        .identity()
        .ok_or_else(|| isolation_forbidden("review filesystem could not be validated"))?;
    pinned.close()?;
    Ok(identity)
}

fn canonical_worktree(
    checks: &ReviewIsolationChecks,
    worktree: &Path,
) -> Result<PathBuf, WeftonError> {
    let _ = entry_identity(checks, worktree)?;
    Ok(worktree.to_path_buf())
}

fn build_isolation_record(
    checks: &ReviewIsolationChecks,
    context: &IsolationContext,
    rows: &[MountRow],
) -> Result<ReviewIsolation, WeftonError> {
    let copies_root = context.data_dir.join("review-copies");
    let parents = [
        copies_root,
        context.root_dir.clone(),
        parent_path(&context.copy_dir)?,
        parent_path(&context.tmp_dir)?,
        context.copy_dir.clone(),
        context.tmp_dir.clone(),
    ];
    let directories = parents
        .iter()
        .map(|path| {
            let identity = entry_identity(checks, path)?;
            Ok(IsolationDirectory {
                path: path.clone(),
                identity,
            })
        })
        .collect::<Result<Vec<_>, WeftonError>>()?;
    let source = canonical_worktree(checks, &context.worktree)?;
    let source_identity = entry_identity(checks, &source)?;
    let mount = Some(coordinate(&context.root_dir, rows)?);
    Ok(ReviewIsolation {
        directories,
        source,
        source_identity,
        mount,
    })
}

fn parent_path(path: &Path) -> Result<PathBuf, WeftonError> {
    path.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| isolation_forbidden("missing review paths"))
}

fn validate_review_layout(
    checks: &ReviewIsolationChecks,
    context: &IsolationContext,
    isolation: &ReviewIsolation,
) -> Result<(), WeftonError> {
    let copies_root = context.data_dir.join("review-copies");
    let work_files = context.root_dir.join("work").join("files");
    let scratch_files = context.root_dir.join("scratch").join("files");
    if context.root_dir.parent() != Some(copies_root.as_path())
        || context.copy_dir != work_files
        || context.tmp_dir != scratch_files
    {
        return Err(isolation_forbidden("untrusted review layout"));
    }
    let expected = [
        copies_root,
        context.root_dir.clone(),
        parent_path(&context.copy_dir)?,
        parent_path(&context.tmp_dir)?,
        context.copy_dir.clone(),
        context.tmp_dir.clone(),
    ];
    if isolation.directories.len() != expected.len() {
        return Err(isolation_forbidden("missing parent identities"));
    }
    for (index, path) in expected.iter().enumerate() {
        let saved = &isolation.directories[index];
        let live = entry_identity(checks, path)?;
        if live.kind != EntryKind::Directory || saved.path != *path || saved.identity != live {
            return Err(isolation_forbidden(
                "review directory or parent was replaced",
            ));
        }
    }
    let source = canonical_worktree(checks, &context.worktree)?;
    let live_source = entry_identity(checks, &source)?;
    if source != isolation.source
        || live_source.kind != EntryKind::Directory
        || live_source != isolation.source_identity
        || paths_overlap_paths(&context.root_dir, &source)
    {
        return Err(isolation_forbidden(
            "review paths overlap or alias the worker tree",
        ));
    }
    Ok(())
}

fn paths_overlap_paths(a: &Path, b: &Path) -> bool {
    path_within(a, b) || path_within(b, a)
}

fn worker_mount_refs(
    source: &Path,
    rows: &[MountRow],
) -> Result<Vec<MountCoordinate>, WeftonError> {
    let mut refs = vec![coordinate(source, rows)?];
    for row in rows
        .iter()
        .filter(|row| path_within(source, Path::new(&row.path)))
    {
        refs.push(MountCoordinate {
            device: row.device.clone(),
            path: row.root.clone(),
        });
    }
    Ok(refs)
}

fn worker_file_identities(
    checks: &ReviewIsolationChecks,
    data_dir: &Path,
    worktree: &Path,
) -> Result<BTreeSet<(u64, u64)>, WeftonError> {
    let boundary = open_boundary(checks, data_dir)?;
    let relative = worktree
        .strip_prefix(data_dir)
        .map_err(|_| isolation_forbidden("review filesystem could not be validated"))?;
    let mut files = BTreeSet::new();
    collect_worker_files(boundary.as_ref(), relative, &mut files)?;
    Ok(files)
}

fn collect_worker_files(
    boundary: &dyn FilesystemBoundary,
    relative: &Path,
    files: &mut BTreeSet<(u64, u64)>,
) -> Result<(), WeftonError> {
    for child in boundary.list(relative)? {
        let child_rel = relative.join(&child);
        let Some(identity) = boundary.stat(&child_rel)? else {
            continue;
        };
        if identity.kind == EntryKind::Directory {
            collect_worker_files(boundary, &child_rel, files)?;
        } else if identity.kind == EntryKind::File {
            files.insert((identity.device, identity.inode));
        }
    }
    Ok(())
}

fn scan_writable_tree(
    checks: &ReviewIsolationChecks,
    data_dir: &Path,
    tree_root: &Path,
    worker_files: &BTreeSet<(u64, u64)>,
) -> Result<(), WeftonError> {
    let boundary = open_boundary(checks, data_dir)?;
    let relative = tree_root
        .strip_prefix(data_dir)
        .map_err(|_| isolation_forbidden("review filesystem could not be validated"))?;
    visit_dir(boundary.as_ref(), checks, data_dir, relative, worker_files)
}

fn open_boundary(
    checks: &ReviewIsolationChecks,
    data_dir: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let pinned = checks._filesystem.checked_path(data_dir, false)?;
    let identity = pinned
        .identity()
        .ok_or_else(|| isolation_forbidden("review filesystem could not be validated"))?;
    pinned.close()?;
    checks
        ._filesystem
        .acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
            registered_source: data_dir.to_path_buf(),
            authorized_identity: identity,
        })
}

fn visit_dir(
    boundary: &dyn FilesystemBoundary,
    checks: &ReviewIsolationChecks,
    data_dir: &Path,
    relative: &Path,
    worker_files: &BTreeSet<(u64, u64)>,
) -> Result<(), WeftonError> {
    for child in boundary.list(relative)? {
        let child_rel = relative.join(&child);
        let absolute = data_dir.join(&child_rel);
        if let Err(error) = checks._filesystem.checked_path(&absolute, false) {
            let symlink_escape = matches!(
                error.details.get("reason"),
                Some(JsonValue::String(reason)) if reason == "symlink_escape"
            );
            if error.code == ErrorCode::Forbidden && symlink_escape {
                return Err(isolation_forbidden(
                    "symlink escapes the writable review trees",
                ));
            }
            return Err(error);
        }
        let Some(identity) = boundary.stat(&child_rel)? else {
            continue;
        };
        if identity.kind == EntryKind::Directory {
            visit_dir(boundary, checks, data_dir, &child_rel, worker_files)?;
        } else if identity.kind == EntryKind::File
            && worker_files.contains(&(identity.device, identity.inode))
        {
            return Err(isolation_forbidden(
                "hardlink aliases a file outside the writable review trees",
            ));
        }
    }
    Ok(())
}
