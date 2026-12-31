use super::*;
pub(super) fn audit_cleanup_summary(
    state: &dyn StatePorts,
    request: &RemovalRequest,
    result: &CleanupResult,
) -> Result<(), WeftonError> {
    let count = |n: usize| {
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            n as u64,
        ))
    };
    let removed: Vec<JsonValue> = result
        .removed
        .iter()
        .map(|r| {
            let id = r.item.agent_id.clone().or_else(|| r.item.name.clone());
            id.map_or(JsonValue::Null, JsonValue::String)
        })
        .collect();
    let data = BTreeMap::from([
        ("gate".to_string(), JsonValue::String("B16".into())),
        ("removedCount".to_string(), count(removed.len())),
        ("removedIds".to_string(), JsonValue::Array(removed)),
        ("skippedCount".to_string(), count(result.skipped.len())),
        ("failed".to_string(), count(result.failed as usize)),
    ]);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &request.actor,
        "cleanup.summary",
        &request
            .project_id
            .clone()
            .map_or(JsonValue::Null, JsonValue::String),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

#[derive(Default)]
pub(super) struct CleanupLocks(
    pub(super) Vec<Box<dyn wefton_feature_ports::agents::AgentLockHandle>>,
);

impl Drop for CleanupLocks {
    fn drop(&mut self) {
        for lock in self.0.drain(..).rev() {
            let _ = lock.release();
        }
    }
}

impl CleanupLocks {
    fn confirm(&self) -> bool {
        !self.0.is_empty()
            && self
                .0
                .iter()
                .all(|lock| lock.is_held() && !lock.lost() && lock.heartbeat().is_ok())
            && self.0.iter().all(|lock| lock.is_held() && !lock.lost())
    }
}

/// Snapshot a dirty worktree's uncommitted work into the project
/// repository under `refs/wefton/kept/` before a `--force` removal
/// destroys it, as the seat-copy sweep does. Returns the kept ref.
/// Any failure keeps the worktree: the caller counts it failed and
/// skips instead of removing. A failed keep leaves the worktree's
/// index exactly as found: the index tree is snapshotted first and
/// read back on any failure after staging.
fn keep_dirty_snapshot(
    process: &dyn ProcessPort,
    root: &std::path::Path,
    worktree: &std::path::Path,
    repo: &std::path::Path,
    agent: &str,
    now: std::time::SystemTime,
    whose_worktree: &wefton_foundation::git_repo::GitRepo,
) -> Result<String, WeftonError> {
    // The index as found, before staging touches it. When even this
    // fails, nothing was staged yet and the index is untouched.
    let snapshot = git_output_at(process, root, worktree, &["write-tree"], whose_worktree)?;
    let snapshot = snapshot.trim().to_string();
    let kept =
        keep_dirty_snapshot_staged(process, root, worktree, repo, agent, now, whose_worktree);
    if kept.is_err() {
        // Best effort: the original failure is the answer either way.
        let _ = git_output_at(
            process,
            root,
            worktree,
            &["read-tree", snapshot.as_str()],
            whose_worktree,
        );
    }
    kept
}

fn keep_dirty_snapshot_staged(
    process: &dyn ProcessPort,
    root: &std::path::Path,
    worktree: &std::path::Path,
    repo: &std::path::Path,
    agent: &str,
    now: std::time::SystemTime,
    whose_worktree: &wefton_foundation::git_repo::GitRepo,
) -> Result<String, WeftonError> {
    // Stage the whole content; the branch does not move.
    git_output_at(process, root, worktree, &["add", "-A"], whose_worktree)?;
    // A submodule's own uncommitted work is not in any commit of the
    // worktree: staging its gitlink alone would keep nothing.
    let staged = git_output_at(
        process,
        root,
        worktree,
        &["ls-files", "--stage", "-z"],
        whose_worktree,
    )?;
    if staged.split('\0').any(|row| row.starts_with("160000 ")) {
        return Err(cleanup_error(
            ErrorCode::Conflict,
            "worktree holds a submodule with its own work",
            "nested_repository",
        ));
    }
    let tree = git_output_at(process, root, worktree, &["write-tree"], whose_worktree)?;
    let commit = git_output_at(
        process,
        root,
        worktree,
        &[
            "-c",
            "user.name=wefton",
            "-c",
            "user.email=wefton@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit-tree",
            tree.trim(),
            "-p",
            "HEAD",
            "-m",
            "wefton: uncommitted work of a retired seat",
        ],
        whose_worktree,
    )?;
    let commit = commit.trim().to_string();
    let seconds = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let name = format!(
        "{}{seconds}/{agent}/{commit}",
        crate::ops_retention_host::worktrees::copy_keep::KEPT_PREFIX
    );
    let whose_repo = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(None, repo);
    git_output_at(
        process,
        root,
        repo,
        &["update-ref", &name, &commit],
        &whose_repo,
    )?;
    if git_output_at(
        process,
        root,
        repo,
        &["rev-parse", "--verify", &name],
        &whose_repo,
    )?
    .trim()
        != commit
    {
        return Err(cleanup_error(
            ErrorCode::IntegrityFailure,
            "kept ref did not stick",
            "copy_not_kept",
        ));
    }
    Ok(name)
}

pub(super) fn delete_item(
    state: &dyn StatePorts,
    process: &dyn ProcessPort,
    request: &RemovalRequest,
    item: &LeftoverItem,
    intent: &CleanupIntent,
    locks: &CleanupLocks,
) -> Result<Result<DeletedItem, CleanupSkipReason>, WeftonError> {
    let Some(path) = &item.path else {
        return Ok(Err(CleanupSkipReason::RemoveFailed));
    };
    let mut branch = None;
    if item.kind == LeftoverKind::State {
        let boundary = open_boundary(state, &request.data_dir)?;
        let Ok(rel) = path.strip_prefix(&request.data_dir) else {
            return Ok(Err(CleanupSkipReason::OutsideDataDir));
        };
        if !safe_directory(state, &*boundary, &request.data_dir, rel) {
            return Ok(Err(CleanupSkipReason::OutsideDataDir));
        }
        if !locks.confirm() {
            boundary.close()?;
            return Ok(Err(CleanupSkipReason::InUse));
        }
        if !boundary.remove_tree_expect(rel, &intent.identity)? {
            return Ok(Err(CleanupSkipReason::RemoveFailed));
        }
        boundary.close()?;
    } else if item.kind == LeftoverKind::Worktree {
        if item.dirty == Some(true) && !request.force {
            return Ok(Err(CleanupSkipReason::Dirty));
        }
        if !inside_writer_worktree_roots(state, path, &request.data_dir, item.project_id.as_deref())
        {
            return Ok(Err(CleanupSkipReason::OutsideDataDir));
        }
        let pinned = state.filesystem().checked_path(path, false)?;
        pinned.check()?;
        if pinned.identity().as_ref() != Some(&intent.identity) {
            return Ok(Err(CleanupSkipReason::RemoveFailed));
        }
        let root = state.filesystem().real_path(Path::new("."))?;
        let whose = whose_for_leftover(path, item.repo.as_deref());
        let dirty = !git_output_at(process, &root, path, &["status", "--porcelain"], &whose)?
            .trim()
            .is_empty();
        if dirty && !request.force {
            return Ok(Err(CleanupSkipReason::Dirty));
        }
        let head = git_output_at(process, &root, path, &["rev-parse", "HEAD"], &whose)?;
        if Some(head.trim()) != intent.head.as_deref() {
            return Ok(Err(CleanupSkipReason::RemoveFailed));
        }
        if let Some(reason) = worktree_protection(state, process, request, item)? {
            return Ok(Err(reason));
        }
        branch = match git_output_at(process, &root, path, &["branch", "--show-current"], &whose) {
            Ok(value) => Some(value.trim().to_string()).filter(|s| !s.is_empty()),
            Err(error) if wefton_execution_ports::process::is_spawn_uncertain(&error) => {
                return Err(error);
            }
            Err(_) => None,
        };
        let repo = item.repo.as_deref().ok_or_else(|| {
            cleanup_error(
                ErrorCode::NotFound,
                "project repository missing",
                "not_found",
            )
        })?;
        if same_resolved(state, Path::new(repo), path) {
            return Ok(Err(CleanupSkipReason::ProjectRepo));
        }
        pinned.check_parents()?;
        let target = root.join(path);
        if !locks.confirm() {
            pinned.close()?;
            return Ok(Err(CleanupSkipReason::InUse));
        }
        // A `--force` removal of a dirty worktree destroys uncommitted
        // work: keep it in a ref first. Whatever cannot be kept stays.
        let mut kept = Vec::new();
        if dirty && request.force {
            kept.push(keep_dirty_snapshot(
                process,
                &root,
                path,
                Path::new(repo),
                &keep_agent_label(item),
                request.now,
                &whose,
            )?);
        }
        if let Err(error) = remove_git_worktree_at(
            process,
            &root,
            Path::new(repo),
            &target,
            dirty && request.force,
        ) {
            // The worktree stays, so the minted refs would vouch for
            // nothing removed: drop them again instead of leaving
            // kept refs behind. The work itself is safe in the
            // staying folder, and the next run keeps it afresh.
            let whose_repo = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(
                None,
                Path::new(repo),
            );
            for name in &kept {
                let _ = git_output_at(
                    process,
                    &root,
                    Path::new(repo),
                    &["update-ref", "-d", name.as_str()],
                    &whose_repo,
                );
            }
            return Err(error);
        }
        pinned.close()?;
        return Ok(Ok(DeletedItem { branch, kept }));
    } else {
        return Ok(Err(CleanupSkipReason::EngineUnavailable));
    }
    Ok(Ok(DeletedItem::branch(branch)))
}

pub(super) fn labelled_item(item: &LeftoverItem) -> String {
    let body = match item.kind {
        LeftoverKind::State => format!(
            "state folder {} ({})",
            item.path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "null".to_string()),
            size_text(item.bytes)
        ),
        LeftoverKind::Volume => format!(
            "state volume {}{} (size not measured)",
            item.name.as_deref().unwrap_or("null"),
            if item.run_scoped == Some(true) {
                " (one-run reviewer home)"
            } else {
                ""
            }
        ),
        LeftoverKind::Container => format!(
            "verification container {}",
            item.name.as_deref().unwrap_or("null")
        ),
        LeftoverKind::Worktree => format!(
            "worktree {}{}",
            item.path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "null".to_string()),
            if item.dirty == Some(true) {
                " (uncommitted changes)"
            } else {
                ""
            }
        ),
    };
    if item.kind == LeftoverKind::Container {
        format!(
            "  project {}: {body}",
            item.project_id.as_deref().unwrap_or("null")
        )
    } else {
        format!(
            "  {} ({}): {body}",
            item.agent_name
                .as_deref()
                .or(item.agent_id.as_deref())
                .unwrap_or("null"),
            item.agent_id.as_deref().unwrap_or("null")
        )
    }
}
