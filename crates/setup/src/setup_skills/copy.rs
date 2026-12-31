use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort,
};

use crate::operations::setup_path_has_secret;
use crate::setup_skills::SkillCopyOutcome;

const SOURCE_NOT_IN_FIRST_RELEASE: &str = "setup_skill_source_not_in_first_release";
const OVERWRITE_UNAVAILABLE: &str = "setup_skill_overwrite_unavailable";
const UNSAFE_ENTRY: &str = "setup_skill_unsafe_entry";
const SOURCE_UNREADABLE: &str = "setup_skill_source_unreadable";
const PRECOMMIT_CHANGED: &str = "setup_skill_precommit_changed";
const CLEANUP_UNCERTAIN: &str = "setup_skill_cleanup_uncertain";
const PUBLISH_FAILED: &str = "setup_skill_publish_failed";

fn refusal(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        code,
        &format!("{en} / {zh}"),
        &details,
        &held_value_registry(),
    )
}

fn unsafe_entry() -> WeftonError {
    refusal(
        ErrorCode::Forbidden,
        "Skill copy refused an unsafe path or entry",
        "技能複製拒絕了不安全的路徑或項目",
        UNSAFE_ENTRY,
    )
}

pub(super) fn overwrite_refused() -> WeftonError {
    refusal(
        ErrorCode::Unsupported,
        "Skill copy overwrite is unavailable in this release",
        "此版本不支援覆寫技能檔案",
        OVERWRITE_UNAVAILABLE,
    )
}

pub(super) fn missing_embedded_source() -> WeftonError {
    refusal(
        ErrorCode::Unsupported,
        "The packaged skill source is not available in this release",
        "此版本未提供封裝的技能來源",
        SOURCE_NOT_IN_FIRST_RELEASE,
    )
}

fn is_timeout(error: &WeftonError) -> bool {
    error.details.get("reason") == Some(&JsonValue::String("setup_skill_io_timeout".to_string()))
}

fn safety(error: WeftonError) -> WeftonError {
    if is_timeout(&error) || error.details.contains_key("reason") {
        return error;
    }
    unsafe_entry()
}

fn precommit_changed() -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "Skill copy destination changed before publication",
        "技能複製發佈前目的地已變更",
        PRECOMMIT_CHANGED,
    )
}

fn precommit(error: WeftonError) -> WeftonError {
    if is_timeout(&error) {
        return error;
    }
    if error.code == ErrorCode::Conflict || !error.details.contains_key("reason") {
        return precommit_changed();
    }
    error
}

fn publish(error: WeftonError) -> WeftonError {
    if is_timeout(&error) {
        return error;
    }
    if error.code == ErrorCode::Conflict {
        return precommit_changed();
    }
    if error.details.contains_key("reason") {
        return error;
    }
    refusal(
        ErrorCode::IoError,
        "Skill copy publication failed",
        "技能複製發佈失敗",
        PUBLISH_FAILED,
    )
}

struct PlannedFile {
    relative: PathBuf,
    identity: EntryIdentity,
}

struct Plan {
    name: &'static str,
    source: PathBuf,
    destination: PathBuf,
    files: Vec<PlannedFile>,
}

fn boundary_for(
    fs: &dyn FilesystemPort,
    dir: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let pinned = fs.checked_path(dir, false).map_err(safety)?;
    let opened = (|| {
        pinned.check().map_err(safety)?;
        pinned.check_parents().map_err(safety)?;
        let identity = pinned.identity().ok_or_else(unsafe_entry)?;
        if identity.kind != EntryKind::Directory {
            return Err(unsafe_entry());
        }
        fs.acquire(&AcquisitionRequest {
            registered_source: dir.to_path_buf(),
            authorized_identity: identity,
        })
    })();
    let closed = pinned.close();
    let boundary = opened?;
    closed?;
    Ok(boundary)
}

fn typed(error: &WeftonError) -> bool {
    is_timeout(error) || error.details.contains_key("reason")
}

fn target_boundary_for(
    fs: &dyn FilesystemPort,
    target: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let pinned = fs.checked_path(target, false).map_err(|error| {
        if typed(&error) || error.code != ErrorCode::NotFound {
            return safety(error);
        }
        error
    })?;
    let opened = (|| {
        pinned.check().map_err(safety)?;
        pinned.check_parents().map_err(safety)?;
        let identity = pinned.identity().ok_or_else(unsafe_entry)?;
        if identity.kind != EntryKind::Directory {
            return Err(unsafe_entry());
        }
        fs.acquire(&AcquisitionRequest {
            registered_source: target.to_path_buf(),
            authorized_identity: identity,
        })
    })();
    let closed = pinned.close();
    let boundary = opened?;
    closed?;
    Ok(boundary)
}

fn walk_source(
    fs: &dyn FilesystemPort,
    boundary: &dyn FilesystemBoundary,
    source: &Path,
    relative: &Path,
    files: &mut Vec<PlannedFile>,
    remaining: &mut usize,
) -> Result<(), WeftonError> {
    if relative.components().count() > 16 {
        return Err(unsafe_entry());
    }
    let mut names: Vec<_> = boundary
        .list_entries_bounded(relative, *remaining, 256 * 1024)?
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    *remaining = remaining
        .checked_sub(names.len())
        .ok_or_else(unsafe_entry)?;
    names.sort();
    for name in names {
        let child = relative.join(&name);
        if boundary.read_link(&child)?.is_some() {
            return Err(unsafe_entry());
        }
        let identity = boundary.stat(&child)?.ok_or_else(unsafe_entry)?;
        match identity.kind {
            EntryKind::Directory => walk_source(fs, boundary, source, &child, files, remaining)?,
            EntryKind::File => {
                let absolute = source.join(&child);
                let stat = fs.entry_stat(&absolute).map_err(safety)?;
                if stat.link_count != 1 {
                    return Err(unsafe_entry());
                }
                files.push(PlannedFile {
                    relative: child,
                    identity,
                });
            }
        }
    }
    Ok(())
}

enum PlanOutcome {
    Unavailable,
    ConfirmationRequired {
        source: PathBuf,
        destination: PathBuf,
    },
    Ready(Plan),
}

fn preflight(
    target: &Path,
    confirmed: bool,
    overwrite: bool,
    targets: &[PathBuf],
    source: Option<&Path>,
    fs: &dyn FilesystemPort,
) -> Result<PlanOutcome, WeftonError> {
    if !confirmed {
        return Ok(PlanOutcome::Unavailable);
    }
    if target.as_os_str().is_empty() {
        return Ok(PlanOutcome::Unavailable);
    }
    if !targets.iter().any(|member| member == target) {
        return Ok(PlanOutcome::Unavailable);
    }
    let Some(source) = source else {
        return Err(missing_embedded_source());
    };
    let destination = target.join("wefton");
    if setup_path_has_secret(source) || setup_path_has_secret(&destination) {
        return Ok(PlanOutcome::Unavailable);
    }
    let target_boundary = match target_boundary_for(fs, target) {
        Ok(boundary) => boundary,
        Err(error) if typed(&error) => return Err(error),
        Err(error) if error.code == ErrorCode::NotFound => {
            return Ok(PlanOutcome::Unavailable);
        }
        Err(error) => return Err(safety(error)),
    };
    match target_boundary.stat(Path::new("wefton")) {
        Ok(Some(_)) => {
            boundary_for(fs, &destination)
                .map_err(|error| if typed(&error) { error } else { unsafe_entry() })?;
            if overwrite {
                return Err(overwrite_refused());
            }
            return Ok(PlanOutcome::ConfirmationRequired {
                source: source.to_path_buf(),
                destination,
            });
        }
        Ok(None) => {}
        Err(error) => return Err(error),
    }
    let plan = plan_files("wefton", source, destination, fs)?;
    Ok(PlanOutcome::Ready(plan))
}

fn plan_files(
    name: &'static str,
    source: &Path,
    destination: PathBuf,
    fs: &dyn FilesystemPort,
) -> Result<Plan, WeftonError> {
    let source_boundary = boundary_for(fs, source).map_err(|error| {
        if typed(&error) {
            error
        } else if error.code == ErrorCode::NotFound {
            refusal(
                ErrorCode::NotFound,
                "Skill copy source cannot be read",
                "無法讀取技能複製來源",
                SOURCE_UNREADABLE,
            )
        } else {
            unsafe_entry()
        }
    })?;
    let mut files = Vec::new();
    walk_source(
        fs,
        source_boundary.as_ref(),
        source,
        Path::new(""),
        &mut files,
        &mut 1024,
    )?;
    files.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(Plan {
        name,
        source: source.to_path_buf(),
        destination,
        files,
    })
}

fn ensure_child(
    fs: &dyn FilesystemPort,
    parent: &dyn FilesystemBoundary,
    parent_abs: &Path,
    name: &str,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let relative = Path::new(name);
    match parent.stat(relative)? {
        Some(identity) => {
            if identity.kind != EntryKind::Directory {
                return Err(unsafe_entry());
            }
        }
        None => {
            parent.create_directory(relative)?;
        }
    }
    boundary_for(fs, &parent_abs.join(name))
}

fn publish_file(
    plan: &Plan,
    file: &PlannedFile,
    fs: &dyn FilesystemPort,
    source_boundary: &dyn FilesystemBoundary,
) -> Result<(), WeftonError> {
    let opened =
        source_boundary.acquire_owned(&file.relative, &file.identity, "setup-skill-source")?;
    let bytes = opened.read_bounded(8 * 1024 * 1024)?;
    let parent_rel = file.relative.parent().unwrap_or_else(|| Path::new(""));
    let mut boundary = boundary_for(fs, &plan.destination)?;
    let mut parent_abs = plan.destination.clone();
    for component in parent_rel.components() {
        let name = component.as_os_str().to_str().ok_or_else(unsafe_entry)?;
        let child = ensure_child(fs, boundary.as_ref(), &parent_abs, name)?;
        parent_abs = parent_abs.join(name);
        boundary = child;
    }
    let final_name = file
        .relative
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(unsafe_entry)?;
    let (temporary, mut staged) =
        wefton_state_ports::filesystem::setup_stage(boundary.as_ref(), Path::new(""), &bytes)?;
    let published = (|| {
        let parent_pin = fs.checked_path(&parent_abs, false).map_err(precommit)?;
        let rechecked = (|| {
            parent_pin.check().map_err(precommit)?;
            parent_pin.check_parents().map_err(precommit)?;
            let live = source_boundary.stat(&file.relative).map_err(precommit)?;
            if live != Some(file.identity.clone()) {
                return Err(precommit(unsafe_entry()));
            }
            match boundary.stat(Path::new(final_name)).map_err(precommit)? {
                Some(_) => Err(precommit(unsafe_entry())),
                None => Ok(()),
            }
        })();
        let closed = parent_pin.close();
        rechecked?;
        closed.map_err(precommit)?;
        let mut destination = boundary
            .new_child_destination(Path::new(final_name))
            .map_err(|error| {
                if is_timeout(&error) {
                    error
                } else {
                    precommit_changed()
                }
            })?;
        wefton_state_ports::filesystem::rename_setup(staged.as_mut(), destination.as_mut())
            .map_err(publish)?;
        Ok(())
    })();
    match published {
        Ok(()) => staged.sync(),
        Err(error) => {
            let live = boundary.stat(&temporary)?;
            if live != Some(staged.identity()) {
                return Err(refusal(
                    ErrorCode::IoError,
                    "Skill copy cleanup is uncertain; the temporary entry was kept",
                    "技能複製清理狀態不明，已保留暫存檔",
                    CLEANUP_UNCERTAIN,
                ));
            }
            staged.remove().map_err(|_| {
                refusal(
                    ErrorCode::IoError,
                    "Skill copy cleanup is uncertain; the temporary entry was kept",
                    "技能複製清理狀態不明，已保留暫存檔",
                    CLEANUP_UNCERTAIN,
                )
            })?;
            Err(error)
        }
    }
}

fn empty_completion(source: &Path, destination: &Path) -> SkillCopyOutcome {
    SkillCopyOutcome::Copied {
        source: source.to_path_buf(),
        destination: destination.to_path_buf(),
    }
}

fn completion(source: &Path, destination: &Path) -> SkillCopyOutcome {
    SkillCopyOutcome::Copied {
        source: source.to_path_buf(),
        destination: destination.to_path_buf(),
    }
}

/// Creates the listed skills folder of a freshly installed agent when it does not exist yet.
pub(crate) fn create_missing_target(
    target: &Path,
    fs: &dyn FilesystemPort,
) -> Result<(), WeftonError> {
    let (Some(parent), Some(leaf)) = (target.parent(), target.file_name()) else {
        return Ok(());
    };
    let parent_boundary = match boundary_for(fs, parent) {
        Ok(boundary) => boundary,
        // Nothing to create under a parent that is not there: the copy says unavailable.
        Err(error) if error.code == ErrorCode::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if parent_boundary.stat(Path::new(leaf))?.is_none() {
        parent_boundary.create_directory(Path::new(leaf))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/skills_missing_parent.rs"]
mod missing_parent_tests;

pub(super) fn run(
    target: &Path,
    confirmed: bool,
    overwrite: bool,
    targets: &[PathBuf],
    source: Option<&Path>,
    fs: &dyn FilesystemPort,
) -> Result<SkillCopyOutcome, WeftonError> {
    let plan = match preflight(target, confirmed, overwrite, targets, source, fs)? {
        PlanOutcome::Unavailable => return Ok(SkillCopyOutcome::Unavailable),
        PlanOutcome::ConfirmationRequired {
            source,
            destination,
        } => {
            return Ok(SkillCopyOutcome::ConfirmationRequired {
                source,
                destination,
            });
        }
        PlanOutcome::Ready(plan) => plan,
    };
    publish_plan(target, plan, fs)
}

/// Install the shipped tier directories as peers of the base skill. Each is
/// sealed before it becomes visible. A rerun can continue after any tier rename
/// only if the completed tier has the same files and bytes as the shipped source.
pub(crate) fn run_packaged(
    target: &Path,
    confirmed: bool,
    overwrite: bool,
    targets: &[PathBuf],
    source: &Path,
    fs: &dyn FilesystemPort,
) -> Result<SkillCopyOutcome, WeftonError> {
    let base = preflight(target, confirmed, overwrite, targets, Some(source), fs)?;
    if matches!(base, PlanOutcome::Unavailable) {
        return Ok(SkillCopyOutcome::Unavailable);
    }
    let target_boundary = target_boundary_for(fs, target)?;
    let mut plans = Vec::new();
    for tier in super::embedded_tiers::SHIPPED_LEADER_TIERS {
        let plan = plan_files(
            tier.name,
            &source.join(tier.name),
            target.join(tier.name),
            fs,
        )?;
        let Some(identity) = target_boundary.stat(Path::new(tier.name))? else {
            plans.push(plan);
            continue;
        };
        if identity.kind != EntryKind::Directory {
            return Err(unsafe_entry());
        }
        let current = boundary_for(fs, &plan.destination)?;
        if current.identity() != identity || !matches_shipped(&plan, current.as_ref(), fs)? {
            if overwrite {
                return Err(overwrite_refused());
            }
            return Ok(SkillCopyOutcome::ConfirmationRequired {
                source: plan.source,
                destination: plan.destination,
            });
        }
    }
    target_boundary.validate_for_launch()?;
    for plan in plans {
        publish_plan(target, plan, fs)?;
    }
    match base {
        PlanOutcome::Ready(mut plan) => {
            plan.files
                .retain(|file| file.relative == Path::new("SKILL.md"));
            publish_plan(target, plan, fs)
        }
        PlanOutcome::ConfirmationRequired {
            source,
            destination,
        } => Ok(SkillCopyOutcome::ConfirmationRequired {
            source,
            destination,
        }),
        PlanOutcome::Unavailable => Ok(SkillCopyOutcome::Unavailable),
    }
}

fn matches_shipped(
    plan: &Plan,
    current: &dyn FilesystemBoundary,
    fs: &dyn FilesystemPort,
) -> Result<bool, WeftonError> {
    let mut files = Vec::new();
    walk_source(
        fs,
        current,
        &plan.destination,
        Path::new(""),
        &mut files,
        &mut 1024,
    )?;
    files.sort_by(|left, right| left.relative.cmp(&right.relative));
    if files.len() != plan.files.len() {
        return Ok(false);
    }
    let source = boundary_for(fs, &plan.source)?;
    for (live, shipped) in files.iter().zip(&plan.files) {
        if live.relative != shipped.relative {
            return Ok(false);
        }
        let live_file =
            current.acquire_owned(&live.relative, &live.identity, "setup-skill-target")?;
        let shipped_file =
            source.acquire_owned(&shipped.relative, &shipped.identity, "setup-skill-source")?;
        // Shipped pages and tier entry points all fit comfortably within this
        // cap. An oversized installed file is treated as a conflict.
        if live_file.read_bounded(8 * 1024).ok() != Some(shipped_file.read_bounded(8 * 1024)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn publish_plan(
    target: &Path,
    plan: Plan,
    fs: &dyn FilesystemPort,
) -> Result<SkillCopyOutcome, WeftonError> {
    if plan.files.is_empty() {
        let target_boundary = boundary_for(fs, target)?;
        if target_boundary.stat(Path::new(plan.name))?.is_none() {
            target_boundary.create_directory(Path::new(plan.name))?;
        }
        return Ok(empty_completion(&plan.source, &plan.destination));
    }
    // Only the complete directory is ever visible under its skill name. A crashed
    // copy is neither a prior installation nor authority to overwrite one.
    use wefton_foundation::core_ids::{new_id, opaque_id_text};
    let source_boundary = boundary_for(fs, &plan.source)?;
    let target_boundary = boundary_for(fs, target)?;
    let stage = format!(".wefton-setup-{}", opaque_id_text(&new_id("bundle")?));
    let mut directory = target_boundary.create_private_directory(Path::new(&stage))?;
    let mut plan = plan;
    let destination = std::mem::replace(&mut plan.destination, target.join(&stage));
    let bound = boundary_for(fs, &plan.destination)?;
    if bound.identity() != directory.identity() {
        return Err(precommit_changed());
    }
    for file in &plan.files {
        bound.validate_for_launch()?;
        publish_file(&plan, file, fs, source_boundary.as_ref())?;
    }
    bound.validate_for_launch()?;
    drop(bound);
    let mut dest = target_boundary
        .new_child_destination(Path::new(plan.name))
        .map_err(precommit)?;
    wefton_state_ports::filesystem::rename_setup(directory.as_mut(), dest.as_mut())
        .map_err(precommit)?;
    target_boundary.sync_directory(Path::new(""))?;
    Ok(completion(&plan.source, &destination))
}
