use std::collections::BTreeMap;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;

use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonNumber;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::EntryKind;
use wefton_state_ports::filesystem::FilesystemBoundary;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{Bounded, StorePort};

use crate::review_copy::CopyRemovalReason;
use crate::review_copy::DESCRIPTOR_NAME;
use crate::review_copy::MAX_SYMLINK_HOPS;
use crate::review_copy::REVIEW_COPY_DIRNAME;
use crate::review_copy::REVIEW_COPY_RETAINED_DIRNAME;
use crate::review_copy::ReviewCopies;
use crate::review_copy::SweepRequest;
use crate::review_copy::SweepResult;
use crate::review_copy::acquire_directory;
use crate::review_copy::binding;
use crate::review_copy::check_envelope_ownership;
use crate::review_copy::entry_identity;
use crate::review_copy::fs_walk;
use crate::review_copy::legacy_sweep_remove;
use crate::review_copy::remove_review_copy;
use crate::review_copy::require_project_scope;
use crate::review_copy::scope_error;

pub const RETAINED_DEFAULT_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

pub const RETAINED_DEFAULT_MAX_BYTES: u64 = 1024 * 1024 * 1024;

pub const RETAINED_MEASURE_FILE_CAP_BYTES: u64 = 64 * 1024 * 1024;

const MAX_SWEEP_TARGETS: usize = 10_000;
const MAX_SWEEP_NAME_BYTES: usize = 4 * 1024 * 1024;

const MAX_RETAINED_SCAN_ENTRIES: usize = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetainedLimits {
    pub max_age_ms: u64,
    pub max_bytes: u64,

    pub measure_file_cap_bytes: u64,
}

impl Default for RetainedLimits {
    fn default() -> Self {
        RetainedLimits {
            max_age_ms: RETAINED_DEFAULT_AGE_MS,
            max_bytes: RETAINED_DEFAULT_MAX_BYTES,
            measure_file_cap_bytes: RETAINED_MEASURE_FILE_CAP_BYTES,
        }
    }
}

struct Attachment {
    task_id: String,
    reviewer: String,
    state: Option<String>,
}

fn stored_text(value: Option<&JsonValue>) -> &str {
    match value {
        Some(JsonValue::String(text)) => text.as_str(),
        _ => "",
    }
}

#[cfg(windows)]
fn ordinary_path(path: &Path) -> PathBuf {
    path.to_str()
        .map(ordinary_text)
        .map(PathBuf::from)
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(not(windows))]
fn ordinary_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[cfg(windows)]
fn ordinary_text(text: &str) -> String {
    let stripped = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.to_string()
    };
    stripped.replace('\\', "/")
}

#[cfg(not(windows))]
fn ordinary_text(text: &str) -> String {
    text.to_string()
}

fn find_attachments(
    store: &dyn StorePort,
    envelope: &Path,
) -> Result<Vec<Attachment>, WeftonError> {
    let envelope_text = ordinary_text(&envelope.to_string_lossy());
    let work_text = ordinary_text(&envelope.join("work").join("files").to_string_lossy());
    let attachment = |fields: &BTreeMap<String, JsonValue>| {
        binding::find_attachment(fields, |copy| {
            ordinary_text(stored_text(copy.get("dir"))) == work_text
                || ordinary_text(stored_text(copy.get("rootDir"))) == envelope_text
        })
        .map(|copy| stored_text(copy.get("reviewerAgentId")).to_owned())
    };
    let rows = store.list_bounded(
        "tasks",
        &|row| attachment(&row.fields).is_some(),
        MAX_SWEEP_TARGETS,
        MAX_RETAINED_SCAN_ENTRIES,
    )?;
    let Bounded::Complete(rows) = rows else {
        return Err(scope_error());
    };
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            Some(Attachment {
                reviewer: attachment(&row.fields)?,
                state: crate::review_assign::lifecycle::string(&row.fields, "state")
                    .map(str::to_owned),
                task_id: row.id,
            })
        })
        .collect())
}

fn task_closed(state: Option<&str>) -> bool {
    matches!(
        state.map(str::to_ascii_uppercase).as_deref(),
        Some("DONE") | Some("FAILED") | Some("CANCELLED")
    )
}

fn reviewer_live(store: &dyn StorePort, project: &str, reviewer: &str) -> bool {
    if reviewer.is_empty() {
        return false;
    }
    // An unknown answer defers removal until the next sweep.
    !matches!(
        wefton_feature_ports::agents::seat_activity(store, project, reviewer),
        Ok(None)
    )
}

fn predict_blocked(boundary: &dyn FilesystemBoundary, _name: &str) -> Option<bool> {
    match boundary.file_mode(Path::new(""), &boundary.identity()) {
        Ok(mode) => Some(mode & 0o200 == 0),
        Err(_) => None,
    }
}

fn age_ms(now: SystemTime, modified: SystemTime) -> u64 {
    now.duration_since(modified)
        .map(|age| age.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

fn error_reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => "removal_refused".to_string(),
    }
}

fn audit_skip(
    copies: &ReviewCopies,
    task: Option<&str>,
    path: &Path,
    reason: &str,
) -> Result<(), WeftonError> {
    binding::stage_audit(
        &copies._state,
        "review.copy_skipped",
        task,
        None,
        reason,
        vec![(
            "path".to_string(),
            JsonValue::String(path.to_string_lossy().into_owned()),
        )],
    )
}

fn audit_retained_removal(
    copies: &ReviewCopies,
    path: &Path,
    reason: &str,
) -> Result<(), WeftonError> {
    binding::stage_audit(
        &copies._state,
        "review.copy_removed",
        None,
        None,
        reason,
        vec![(
            "path".to_string(),
            JsonValue::String(path.to_string_lossy().into_owned()),
        )],
    )
}

/// The envelope name a retained quarantine entry was moved from:
/// `{base}-{seq}`. None when the name is not in quarantine format.
fn retained_base_name(name: &str) -> Option<&str> {
    let (base, seq) = name.rsplit_once('-')?;
    if base.is_empty() || seq.is_empty() || !seq.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(base)
}

/// The retained dir is shared across projects. A quarantine entry in
/// `{base}-{seq}` format is prunable only when no other project claims
/// `base`; anything else in the dir cannot be another project's quarantine
/// (every project quarantines in the same format) and stays prunable.
fn retained_prunable(copies: &ReviewCopies, canon: &Path, name: &str) -> Result<bool, WeftonError> {
    let Some(base) = retained_base_name(name) else {
        return Ok(true);
    };
    match check_envelope_ownership(copies, base) {
        Ok(_) => Ok(true),
        Err(error) => {
            audit_skip(copies, None, canon, &error_reason(&error))?;
            Ok(false)
        }
    }
}

fn resolve_data_root(
    copies: &ReviewCopies,
    request: &SweepRequest,
) -> Result<PathBuf, WeftonError> {
    require_project_scope(copies)?;
    let fs = copies._state.filesystem();
    let bound_root = fs.bound_data_root().map_err(|_| scope_error())?;
    let data_identity = entry_identity(fs, &bound_root).map_err(|_| scope_error())?;
    let data_canon = fs.real_path(&request.data_dir).map_err(|_| scope_error())?;
    let requested_identity = entry_identity(fs, &data_canon).map_err(|_| scope_error())?;
    if requested_identity != data_identity {
        return Err(scope_error());
    }
    Ok(data_canon)
}

type StoreRoot = Option<(PathBuf, Box<dyn FilesystemBoundary>)>;

fn resolve_store_root(
    copies: &ReviewCopies,
    data_canon: &Path,
    dirname: &str,
) -> Result<StoreRoot, WeftonError> {
    let fs = copies._state.filesystem();
    let lexical = data_canon.join(dirname);
    let data_boundary = acquire_directory(fs, data_canon)?;
    let link = data_boundary.read_link(Path::new(dirname));
    let stat = data_boundary.stat(Path::new(dirname));
    data_boundary.close()?;
    if matches!(link, Ok(Some(_))) {
        audit_skip(copies, None, &lexical, "symlink_escape")?;
        return Ok(None);
    }
    match stat {
        Err(_) => {
            audit_skip(copies, None, &lexical, "invalid_envelope")?;
            Ok(None)
        }
        Ok(None) => Ok(None),
        Ok(Some(identity)) if identity.kind != EntryKind::Directory => {
            audit_skip(copies, None, &lexical, "invalid_envelope")?;
            Ok(None)
        }
        Ok(Some(_)) => {
            let canon = fs.real_path(&lexical).map_err(|_| scope_error())?;
            let boundary = acquire_directory(fs, &lexical)?;
            Ok(Some((ordinary_path(&canon), boundary)))
        }
    }
}

fn child_name(entry: &Path) -> Option<String> {
    let mut parts = entry.components();
    let (Some(Component::Normal(name)), None) = (parts.next(), parts.next()) else {
        return None;
    };
    name.to_str().map(str::to_string)
}

fn resolve_contained(
    boundary: &dyn FilesystemBoundary,
    fs: &dyn FilesystemPort,
    root_canon: &Path,
    name: &str,
) -> Result<Result<PathBuf, String>, WeftonError> {
    if matches!(boundary.read_link(Path::new(name)), Ok(Some(_))) {
        return Ok(Err("symlink_escape".to_string()));
    }
    let mut relative = PathBuf::from(name);
    for _ in 0..MAX_SYMLINK_HOPS {
        match boundary.read_link(&relative) {
            Ok(Some(target)) => {
                let base = root_canon.join(&relative);
                let parent = base.parent().unwrap_or(root_canon);
                let candidate = if target.is_absolute() {
                    target
                } else {
                    parent.join(target)
                };
                let mut normal = PathBuf::new();
                for part in candidate.components() {
                    match part {
                        Component::ParentDir => {
                            normal.pop();
                        }
                        Component::CurDir => {}
                        _ => normal.push(part.as_os_str()),
                    }
                }
                let Ok(within) = normal.strip_prefix(root_canon).map(Path::to_path_buf) else {
                    return Ok(Err("outside_root".to_string()));
                };
                if within.as_os_str().is_empty() {
                    return Ok(Err("outside_root".to_string()));
                }
                relative = within;
            }
            Ok(None) => {
                let full = root_canon.join(&relative);
                let canon = match fs.real_path(&full) {
                    Ok(canon) => canon,
                    Err(_) => return Ok(Err("invalid_envelope".to_string())),
                };
                if ordinary_path(&canon).parent() != Some(ordinary_path(root_canon).as_path()) {
                    return Ok(Err("outside_root".to_string()));
                }
                return match boundary.stat(&relative)? {
                    Some(identity) if identity.kind == EntryKind::Directory => {
                        Ok(Ok(ordinary_path(&canon)))
                    }
                    Some(_) => Ok(Err("invalid_envelope".to_string())),
                    None => Ok(Err("vanished".to_string())),
                };
            }
            Err(_) => return Ok(Err("invalid_envelope".to_string())),
        }
    }
    Ok(Err("symlink_escape".to_string()))
}

#[cfg(windows)]
fn is_native_review_envelope(name: &str) -> bool {
    let prefix = crate::review_copy::NATIVE_REVIEW_COPY_PREFIX;
    name.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

fn sweep_envelope(
    copies: &ReviewCopies,
    request: &SweepRequest,
    root_boundary: &dyn FilesystemBoundary,
    root_canon: &Path,
    store: &dyn StorePort,
    name: &str,
    out: &mut SweepResult,
) -> Result<(), WeftonError> {
    let fs = copies._state.filesystem();
    let envelope_canon = match resolve_contained(root_boundary, fs, root_canon, name)? {
        Ok(canon) => canon,
        Err(reason) if reason == "vanished" => {
            out.skipped.push(root_canon.join(name));
            return Ok(());
        }
        Err(reason) => {
            let target = root_canon.join(name);
            audit_skip(copies, None, &target, &reason)?;
            out.skipped.push(target);
            return Ok(());
        }
    };
    #[cfg(windows)]
    if [
        Some(name),
        envelope_canon.file_name().and_then(|n| n.to_str()),
    ]
    .into_iter()
    .flatten()
    .any(is_native_review_envelope)
    {
        out.skipped.push(envelope_canon);
        return Ok(());
    }
    let modified = match fs.entry_stat(&envelope_canon) {
        Ok(stat) => stat.modified,
        Err(error) if error.code == ErrorCode::Forbidden => {
            audit_skip(copies, None, &envelope_canon, "symlink_escape")?;
            out.skipped.push(envelope_canon);
            return Ok(());
        }
        Err(_) => {
            out.skipped.push(envelope_canon);
            return Ok(());
        }
    };
    if age_ms(request.now, modified) <= request.max_age_ms {
        out.skipped.push(envelope_canon);
        return Ok(());
    }
    let attachments = find_attachments(store, &envelope_canon)?;
    if attachments
        .iter()
        .any(|row| !task_closed(row.state.as_deref()))
        || attachments
            .iter()
            .any(|row| reviewer_live(store, &copies._project_id, &row.reviewer))
    {
        out.skipped.push(envelope_canon);
        return Ok(());
    }
    let audit_task = attachments.first().map(|first| first.task_id.as_str());
    if request.dry_run {
        match predict_blocked(root_boundary, name) {
            Some(true) => out.retained.push(envelope_canon),
            _ => out.removed.push(envelope_canon),
        }
        return Ok(());
    }
    // A descriptor read error leaves the envelope for the next sweep.
    let descriptor_path = PathBuf::from(name).join(DESCRIPTOR_NAME);
    let descriptor = match root_boundary.stat(&descriptor_path) {
        Err(error) => {
            audit_skip(copies, audit_task, &envelope_canon, &error_reason(&error))?;
            out.skipped.push(envelope_canon);
            return Ok(());
        }
        Ok(None) => None,
        Ok(Some(_)) => match root_boundary.read_bounded(&descriptor_path, 64 * 1024) {
            Err(error) => {
                audit_skip(copies, audit_task, &envelope_canon, &error_reason(&error))?;
                out.skipped.push(envelope_canon);
                return Ok(());
            }
            Ok(bytes) => String::from_utf8(bytes)
                .ok()
                .and_then(|text| fs_walk::parse_descriptor(&text))
                .filter(|parsed| fs_walk::descriptor_matches_envelope(parsed, &envelope_canon)),
        },
    };
    let validated = descriptor
        .as_ref()
        .and_then(|parsed| binding::copy_from_descriptor(fs, parsed, &envelope_canon).ok());
    let bound = store.get(
        binding::COLLECTION,
        &binding::binding_id(&copies._project_id, name),
    )?;
    let Some(identity) = root_boundary.stat(Path::new(name))? else {
        out.skipped.push(envelope_canon);
        return Ok(());
    };
    let _guard = match binding::guard_stale_copy(
        fs,
        &envelope_canon,
        &identity,
        validated.as_ref(),
        bound.as_ref(),
    ) {
        Ok(guard) => guard,
        Err(error) => {
            audit_skip(copies, audit_task, &envelope_canon, &error_reason(&error))?;
            out.skipped.push(envelope_canon);
            return Ok(());
        }
    };
    match validated {
        Some(copy) => match remove_review_copy(copies, &copy, CopyRemovalReason::StaleSweep) {
            Ok(removal) => {
                if removal.removed {
                    out.removed.push(envelope_canon);
                } else if let Some(retained) = removal.retained {
                    out.retained.push(retained);
                } else {
                    out.skipped.push(envelope_canon);
                }
            }
            Err(error) => {
                let reason = error_reason(&error);
                audit_skip(copies, audit_task, &envelope_canon, &reason)?;
                out.skipped.push(envelope_canon);
            }
        },
        None => match legacy_sweep_remove(copies, &envelope_canon, &identity) {
            Ok(true) => out.removed.push(envelope_canon.clone()),
            Ok(false) => {
                let gone = fs.real_path(&envelope_canon).is_err();
                if gone {
                    out.removed.push(envelope_canon);
                } else {
                    out.retained.push(envelope_canon);
                }
            }
            Err(error) => {
                let reason = error_reason(&error);
                audit_skip(copies, audit_task, &envelope_canon, &reason)?;
                out.skipped.push(envelope_canon);
            }
        },
    }
    Ok(())
}

fn sweep_copies_store(
    copies: &ReviewCopies,
    request: &SweepRequest,
    data_canon: &Path,
    out: &mut SweepResult,
) -> Result<(), WeftonError> {
    let Some((root_canon, root_boundary)) =
        resolve_store_root(copies, data_canon, REVIEW_COPY_DIRNAME)?
    else {
        let store = binding::owner_store(copies)?;
        return sweep_preparing_rows(
            copies,
            store,
            &data_canon.join(REVIEW_COPY_DIRNAME),
            request,
            out,
        );
    };
    let store = binding::owner_store(copies)?;
    for name in sweep_names(root_boundary.as_ref(), out)? {
        let Some(name) = child_name(&name) else {
            audit_skip(copies, None, &root_canon.join(&name), "invalid_envelope")?;
            out.skipped.push(root_canon.join(&name));
            continue;
        };
        sweep_envelope(
            copies,
            request,
            root_boundary.as_ref(),
            &root_canon,
            store,
            &name,
            out,
        )?;
    }
    sweep_preparing_rows(copies, store, &root_canon, request, out)?;
    root_boundary.close()?;
    Ok(())
}

/// `preparing` rows a dead process left: older than the sweep age, and quiet
/// (no envelope, or one nothing has touched since). A live copy writes its
/// envelope, so it is never quiet; a row without a stamp is never touched.
fn sweep_preparing_rows(
    copies: &ReviewCopies,
    store: &dyn StorePort,
    root_canon: &Path,
    request: &SweepRequest,
    out: &mut SweepResult,
) -> Result<(), WeftonError> {
    let fs = copies._state.filesystem();
    let now_ms = request
        .now
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|age| age.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    let preparing = |row: &wefton_state_ports::store::StoredRecord| {
        matches!(
            row.fields.get("state"),
            Some(JsonValue::String(state)) if state == "preparing"
        )
    };
    let Bounded::Complete(mut rows) = store.list_bounded(
        binding::COLLECTION,
        &preparing,
        MAX_SWEEP_TARGETS,
        MAX_RETAINED_SCAN_ENTRIES,
    )?
    else {
        out.truncated = true;
        return Ok(());
    };
    rows.sort_by(|left, right| left.id.cmp(&right.id));
    for row in rows {
        let envelope_name = match row.fields.get("envelope_name") {
            Some(JsonValue::String(name)) => child_name(Path::new(name)),
            _ => None,
        };
        let target = match &envelope_name {
            Some(name) => root_canon.join(name),
            None => root_canon.join(&row.id),
        };
        // A row without a stamp is the oldest: when its envelope is quiet it
        // is removed like any old row, never skipped forever.
        let prepared = match row.fields.get("prepared_at_ms") {
            Some(JsonValue::Number(JsonNumber::Unsigned(prepared))) => *prepared,
            _ => 0,
        };
        if now_ms.saturating_sub(prepared) <= request.max_age_ms {
            out.skipped.push(target);
            continue;
        }
        let quiet = match &envelope_name {
            Some(name) => match fs.entry_stat(&root_canon.join(name)) {
                Ok(stat) => age_ms(request.now, stat.modified) > request.max_age_ms,
                Err(error) if error.code == ErrorCode::NotFound => true,
                Err(_) => false,
            },
            None => true,
        };
        if !quiet {
            out.skipped.push(target);
            continue;
        }
        if !request.dry_run {
            store.delete(binding::COLLECTION, &row.id, Some(row.version))?;
        }
        out.removed.push(target);
    }
    Ok(())
}

struct RetainedItem {
    name: String,
    canon: PathBuf,
    modified: SystemTime,
}

fn remove_retained_tree(boundary: &dyn FilesystemBoundary, name: &str) -> Result<(), WeftonError> {
    let relative = Path::new(name);
    if cfg!(windows) {
        return boundary.remove_tree(relative);
    }
    let identity = boundary
        .stat(relative)?
        .ok_or_else(|| wefton_state_ports::filesystem::PathRefusal::Changed.at(relative))?;
    crate::review_copy::remove_disposable_tree(boundary, relative, &identity)
}

fn measure_retained_tree(
    boundary: &dyn FilesystemBoundary,
    name: &str,
    scan: &mut usize,
    truncated: &mut bool,
    file_cap: u64,
) -> u64 {
    let mut bytes = 0u64;
    let mut stack = vec![PathBuf::from(name)];
    let mut names_left = 16 * 1024 * 1024;
    let limit = file_cap.saturating_add(1).min(usize::MAX as u64) as usize;
    while let Some(relative) = stack.pop() {
        if *scan >= MAX_RETAINED_SCAN_ENTRIES {
            *truncated = true;
            return bytes;
        }
        *scan += 1;
        if !matches!(boundary.read_link(&relative), Ok(None)) {
            continue;
        }
        match boundary.stat(&relative) {
            Ok(Some(identity)) if identity.kind == EntryKind::Directory => {
                let entries_left = MAX_RETAINED_SCAN_ENTRIES.saturating_sub(*scan + stack.len());
                match boundary.list_entries_bounded(&relative, entries_left, names_left) {
                    Ok(children) => {
                        for child in children {
                            names_left -= child.name.as_os_str().as_encoded_bytes().len();
                            if let Some(name) = child.name.file_name() {
                                stack.push(relative.join(name));
                            }
                        }
                    }
                    Err(error) if error.code == ErrorCode::LimitExceeded => {
                        *truncated = true;
                        return bytes;
                    }
                    Err(_) => {}
                }
            }
            Ok(Some(_)) => match boundary.read_bounded(&relative, limit) {
                Ok(data) if data.len() >= limit => {
                    return u64::MAX;
                }
                Ok(data) => {
                    bytes = bytes.saturating_add(data.len() as u64);
                }
                Err(error) if error.code == ErrorCode::LimitExceeded => {
                    return u64::MAX;
                }
                Err(_) => {}
            },
            _ => {}
        }
    }
    bytes
}

fn prune_retained_store(
    copies: &ReviewCopies,
    request: &SweepRequest,
    limits: &RetainedLimits,
    data_canon: &Path,
    out: &mut SweepResult,
) -> Result<(), WeftonError> {
    let Some((root_canon, root_boundary)) =
        resolve_store_root(copies, data_canon, REVIEW_COPY_RETAINED_DIRNAME)?
    else {
        return Ok(());
    };
    let fs = copies._state.filesystem();
    let mut items = Vec::new();
    for raw in sweep_names(root_boundary.as_ref(), out)? {
        let Some(name) = child_name(&raw) else {
            let target = root_canon.join(&raw);
            audit_skip(copies, None, &target, "invalid_envelope")?;
            out.skipped.push(target);
            continue;
        };
        let canon = match resolve_contained(root_boundary.as_ref(), fs, &root_canon, &name)? {
            Ok(canon) => canon,
            Err(reason) if reason == "vanished" => {
                out.skipped.push(root_canon.join(&name));
                continue;
            }
            Err(reason) => {
                let target = root_canon.join(&name);
                audit_skip(copies, None, &target, &reason)?;
                out.skipped.push(target);
                continue;
            }
        };
        let modified = match fs.entry_stat(&canon) {
            Ok(stat) => stat.modified,
            Err(error) if error.code == ErrorCode::Forbidden => {
                audit_skip(copies, None, &canon, "symlink_escape")?;
                out.skipped.push(canon);
                continue;
            }
            Err(_) => {
                out.skipped.push(canon);
                continue;
            }
        };
        items.push(RetainedItem {
            name,
            canon,
            modified,
        });
    }
    let mut survivors = Vec::new();
    for item in items {
        if age_ms(request.now, item.modified) <= limits.max_age_ms {
            survivors.push(item);
            continue;
        }
        if request.dry_run {
            out.removed.push(item.canon);
            continue;
        }
        if !retained_prunable(copies, &item.canon, &item.name)? {
            out.skipped.push(item.canon);
            continue;
        }
        match remove_retained_tree(root_boundary.as_ref(), &item.name) {
            Ok(()) => {
                audit_retained_removal(copies, &item.canon, "retained_age")?;
                out.removed.push(item.canon);
            }
            Err(error) => {
                audit_skip(copies, None, &item.canon, &error_reason(&error))?;
                out.skipped.push(item.canon);
            }
        }
    }
    let mut scan = 0usize;
    let mut measured: Vec<(RetainedItem, u64)> = Vec::with_capacity(survivors.len());
    for item in survivors {
        let bytes = measure_retained_tree(
            root_boundary.as_ref(),
            &item.name,
            &mut scan,
            &mut out.truncated,
            limits.measure_file_cap_bytes,
        );
        measured.push((item, bytes));
    }
    measured.sort_by(|left, right| {
        left.0
            .modified
            .cmp(&right.0.modified)
            .then_with(|| left.0.name.cmp(&right.0.name))
    });
    let mut total: u64 = measured
        .iter()
        .map(|entry| entry.1)
        .fold(0, u64::saturating_add);
    while total > limits.max_bytes && !measured.is_empty() {
        let position = 0;
        if request.dry_run {
            let (item, bytes) = measured.remove(position);
            total = total.saturating_sub(bytes);
            out.removed.push(item.canon);
            continue;
        }
        let name = measured[position].0.name.clone();
        let canon = measured[position].0.canon.clone();
        if !retained_prunable(copies, &canon, &name)? {
            let (_, bytes) = measured.remove(position);
            total = total.saturating_sub(bytes);
            out.skipped.push(canon);
            continue;
        }
        match remove_retained_tree(root_boundary.as_ref(), &name) {
            Ok(()) => {
                let (_, bytes) = measured.remove(position);
                total = total.saturating_sub(bytes);
                audit_retained_removal(copies, &canon, "retained_size")?;
                out.removed.push(canon);
            }
            Err(error) => {
                let (_, bytes) = measured.remove(position);
                total = total.saturating_sub(bytes);
                audit_skip(copies, None, &canon, &error_reason(&error))?;
                out.skipped.push(canon);
            }
        }
    }
    root_boundary.close()?;
    Ok(())
}

fn sweep_names(
    boundary: &dyn FilesystemBoundary,
    result: &mut SweepResult,
) -> Result<Vec<PathBuf>, WeftonError> {
    match boundary.list_entries_bounded(Path::new(""), MAX_SWEEP_TARGETS, MAX_SWEEP_NAME_BYTES) {
        Ok(entries) => {
            let mut names: Vec<_> = entries.into_iter().map(|entry| entry.name).collect();
            names.sort();
            Ok(names)
        }
        Err(error) if error.code == ErrorCode::LimitExceeded => {
            result.truncated = true;
            Ok(Vec::new())
        }
        Err(error) => Err(error),
    }
}

pub fn sweep_stale_review_copies(
    copies: &ReviewCopies,
    request: &SweepRequest,
) -> Result<SweepResult, WeftonError> {
    sweep_with_limits(copies, request, &RetainedLimits::default())
}

pub fn sweep_with_limits(
    copies: &ReviewCopies,
    request: &SweepRequest,
    limits: &RetainedLimits,
) -> Result<SweepResult, WeftonError> {
    let data_canon = resolve_data_root(copies, request)?;
    let mut out = SweepResult {
        removed: Vec::new(),
        retained: Vec::new(),
        skipped: Vec::new(),
        truncated: false,
    };
    sweep_copies_store(copies, request, &data_canon, &mut out)?;
    prune_retained_store(copies, request, limits, &data_canon, &mut out)?;
    Ok(out)
}

pub fn prune_retained_review_copies(
    copies: &ReviewCopies,
    request: &SweepRequest,
    limits: &RetainedLimits,
) -> Result<SweepResult, WeftonError> {
    let data_canon = resolve_data_root(copies, request)?;
    let mut out = SweepResult {
        removed: Vec::new(),
        retained: Vec::new(),
        skipped: Vec::new(),
        truncated: false,
    };
    prune_retained_store(copies, request, limits, &data_canon, &mut out)?;
    Ok(out)
}
