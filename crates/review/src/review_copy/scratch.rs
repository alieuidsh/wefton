use crate::review_assign::{
    instruction_files::{POLICY, policy_for, require_policy},
    lifecycle::{copy_budget, policy, string},
};
use std::path::Path;
use std::time::{Duration, Instant};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::ScratchLock;

/// Clear the old guest files and render from pinned Git objects through
/// the same acquired directory. A failed reset never spends the binding.
pub(super) fn reset(
    copies: &super::ReviewCopies,
    task: &super::StoredRecord,
    copy: &super::ReviewCopy,
    binding: &super::StoredRecord,
    deadline: Instant,
) -> Result<Option<ScratchLock>, WeftonError> {
    use wefton_state_ports::filesystem::PathRefusal;
    let state = copies._state.as_ref();
    let fs = state.filesystem();
    let data = fs.bound_data_root()?;
    let guard = policy_for(&data)?;
    let fingerprint = string(&binding.fields, POLICY);
    if !super::binding::projection_current(binding, task, guard.policy_fingerprint()) {
        return Err(super::changed_source());
    }
    let time_left = || {
        copies
            ._clock
            .deadline_after(Duration::ZERO)
            .is_some_and(|now| now < deadline)
    };
    let result = (|| {
        let scratch = super::acquire_directory(fs, &copy.tmp_dir)?;
        if binding.fields.get("scratch_identity")
            != Some(&super::binding::identity_value(&scratch.identity()))
        {
            return Err(PathRefusal::Changed.at(&copy.tmp_dir));
        }
        let lock = scratch.clear_review_scratch(deadline)?;
        if binding.fields.contains_key("request_id") {
            let material =
                super::restart::TurnMaterial::build(copies, task, copy, binding, &guard)?;
            let room = copy_budget(state, task, &policy(state, &copies._project_id)?)?
                .saturating_sub(copy.copied_bytes);
            let git = copies._git.as_deref().ok_or_else(super::changed_source)?;
            let repo = matches!(
                material.projection.diff,
                Some(super::instructions::WorkerDiff::Commits { .. })
            )
            .then(|| {
                crate::review_repo::ScopedReviewRepo::create_with_git(
                    git,
                    fs,
                    &data,
                    &copy.isolation.source,
                )
            })
            .transpose()?;
            if !time_left() {
                return Err(super::instructions::refused());
            }
            material.projection.write_diff(
                fs,
                &copy.tmp_dir,
                scratch.as_ref(),
                repo.as_ref().map(|repo| (git, repo.repo())),
                room,
            )?;
        }
        scratch.validate_for_launch()?;
        scratch.close()?;
        if !time_left() {
            return Err(super::instructions::refused());
        }
        Ok(lock)
    })();
    let lock = result.map_err(|error| failure(&copy.tmp_dir, error))?;
    require_policy(&data, fingerprint)?;
    Ok(lock)
}

pub(crate) fn failure(path: &Path, error: WeftonError) -> WeftonError {
    use wefton_foundation::core_error::ErrorCode;
    if error.details.get("reason") == Some(&super::s("EUNSAFE")) {
        return error;
    }
    let busy = error.code == ErrorCode::Conflict
        && error.details.get("reason") == Some(&super::s("review_scratch_busy"));
    let (reason, action) = if busy {
        (
            "review_scratch_busy",
            "Wait for the current reviewer turn to exit and retry.",
        )
    } else {
        (
            "review_scratch_unavailable",
            "Check this directory for mounts, permissions or disk space, then retry the review.",
        )
    };
    super::fail(
        error.code,
        format!(
            "Review scratch {}: {}. {action}",
            path.display(),
            error.message
        ),
        vec![
            ("reason".into(), super::s(reason)),
            ("path".into(), super::s(&path.to_string_lossy())),
        ],
    )
}

#[cfg(target_os = "linux")]
pub fn prepare_linux_review_scratch(
    copies: &super::ReviewCopies,
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
    assignment: &str,
    deadline: Instant,
) -> Result<ScratchLock, WeftonError> {
    use super::{
        binding, changed_source, launch_copy_attachment, ordinary_path, parse_stored_copy,
    };
    let work = &request.work;
    let ([task], [content, scratch]) = (
        work.task_ids.as_slice(),
        request.policy.review_roots.as_slice(),
    ) else {
        return Err(changed_source());
    };
    let project = &work.project_id;
    if project != &copies._project_id {
        return Err(changed_source());
    }
    let state = copies._state.as_ref();
    let store = state.project_store(project)?;
    let row = store.get("tasks", task)?.ok_or_else(changed_source)?;
    let revision = crate::review_assign::lifecycle::unsigned(&row.fields, "reportRevision")
        .ok_or_else(changed_source)?;
    let copy = parse_stored_copy(launch_copy_attachment(
        &row.fields,
        &work.agent_id,
        revision,
        assignment,
    )?)?;
    if request.policy.role != "reviewer"
        || copy.reviewer_agent_id != work.agent_id
        || copy.report_revision != revision
        || ordinary_path(Path::new(content)) != ordinary_path(&copy.dir)
        || ordinary_path(Path::new(scratch)) != ordinary_path(&copy.tmp_dir)
    {
        return Err(changed_source());
    }
    let part = crate::review::parts::parts_manifest_present(&row.fields).then_some(assignment);
    binding::verify_launch_binding(state, project, task, &copy, part)
        .map_err(super::mark_copy_start_refusal)?;
    let name = copy
        .root_dir
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(changed_source)?;
    let binding = store
        .get(binding::COLLECTION, &binding::binding_id(project, name))?
        .ok_or_else(changed_source)?;
    let lock = reset(copies, &row, &copy, &binding, deadline)
        .map_err(super::mark_copy_start_refusal)?
        .ok_or_else(changed_source)?;
    store.update(
        binding::COLLECTION,
        &binding.id,
        Some(binding.version),
        &mut |row| {
            super::restart::spend(row, work)?;
            Ok(None)
        },
    )?;
    Ok(lock)
}
