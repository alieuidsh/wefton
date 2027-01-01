use super::WorktreeKeptReason as Reason;

#[cfg(target_os = "linux")]
#[path = "ops_fresh_orphan.rs"]
mod fresh_orphan;

#[path = "ops_copy_keep.rs"]
pub(crate) mod copy_keep;
use super::{host_error, same_protected_path};
use copy_keep::SeatCopy;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use wefton_feature_ports::agents::{AgentLockHandle, AgentService};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{AcquisitionRequest, ListedKind};
use wefton_state_ports::store::StatePorts;

struct HostAgentRow {
    id: String,
    status: String,
    worktree: Option<std::path::PathBuf>,
    retired_at: Option<std::time::SystemTime>,
}

fn decode_host_agent(row: &wefton_foundation::core_error::JsonValue) -> Option<HostAgentRow> {
    use wefton_foundation::core_error::JsonValue;
    let JsonValue::Object(fields) = row else {
        return None;
    };
    let string = |key: &str| match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    let id = string("id")?;
    let status = string("status")?;
    if id.is_empty() || status.is_empty() {
        return None;
    }
    let worktree = string("worktree")
        .or_else(|| string("worktreePath"))
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from);
    let retired_at = string("retiredAt")
        .as_deref()
        .and_then(wefton_foundation::runtime_time::parse_iso_time)
        .or_else(|| {
            string("updatedAt")
                .as_deref()
                .and_then(wefton_foundation::runtime_time::parse_iso_time)
        });
    Some(HostAgentRow {
        id,
        status,
        worktree,
        retired_at,
    })
}

fn worktree_days(
    project: &wefton_feature_ports::projects::ProjectRecord,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let limits = match &project.policy {
        JsonValue::Object(policy) => policy
            .get("limits")
            .cloned()
            .unwrap_or(JsonValue::Object(std::collections::BTreeMap::new())),
        _ => JsonValue::Object(std::collections::BTreeMap::new()),
    };
    let effective =
        wefton_policy_rules::policy_limits::retention_limits_of(&limits).map_err(|error| {
            host_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                &error.message,
                "retention_policy_invalid",
            )
        })?;
    let JsonValue::Object(effective) = &effective else {
        return Err(host_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "retention policy limits must resolve to an object",
            "retention_policy_invalid",
        ));
    };
    match effective.get("worktree_days") {
        Some(JsonValue::Number(JsonNumber::Unsigned(days))) => Ok(*days),
        Some(JsonValue::Number(JsonNumber::Signed(days))) if *days >= 0 => Ok(*days as u64),
        _ => Err(host_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "retention policy worktree_days is not a number",
            "retention_policy_invalid",
        )),
    }
}

const TASK_LIMIT: usize = 100_000;

#[derive(Default)]
struct TaskProtection {
    open: BTreeSet<String>,
    uncertain: BTreeSet<String>,
    unknown_assignee: bool,
}

fn task_protection(
    state: &dyn StatePorts,
    project_id: &str,
    kept_tasks: &mut BTreeSet<String>,
) -> Result<TaskProtection, WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let store = state.project_store(project_id)?;
    let wefton_state_ports::store::Bounded::Complete(rows) =
        store.list_bounded("tasks", &|_| true, TASK_LIMIT, TASK_LIMIT)?
    else {
        return Err(host_error(
            wefton_foundation::core_error::ErrorCode::LimitExceeded,
            "Worktree task inventory incomplete",
            "worktree_task_limit",
        ));
    };
    let mut protection = TaskProtection::default();
    for row in rows {
        let state = match row.fields.get("state") {
            Some(JsonValue::String(value)) => value.as_str(),
            _ => "",
        };
        let terminal = matches!(state, "DONE" | "FAILED" | "CANCELLED");
        let open = matches!(
            state,
            "PENDING" | "READY" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED" | "VERIFIED"
        );
        // The optional assignee is the only link to a seat. Evidence-only
        // rows have none. A present but unreadable holder could be any seat.
        let mut invalid = !terminal && !open;
        match row.fields.get("assignee") {
            None | Some(JsonValue::Null) => {}
            Some(JsonValue::String(id)) if !id.is_empty() && id.trim() == id => {
                if open {
                    protection.open.insert(id.clone());
                } else if !terminal {
                    protection.uncertain.insert(id.clone());
                }
            }
            _ => {
                invalid = true;
                protection.unknown_assignee |= !terminal;
            }
        }
        if invalid && kept_tasks.len() < TASK_LIMIT {
            kept_tasks.insert(row.id);
        }
    }
    Ok(protection)
}

type Owners = BTreeMap<String, HostAgentRow>;

struct Tree {
    path: PathBuf,
    owners: Owners,
}

fn inventory(
    state: &dyn StatePorts,
    agents: &dyn AgentService,
    project: &str,
) -> Result<BTreeMap<PathBuf, Tree>, WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    let mut trees = BTreeMap::new();
    for row in agents.list_agent_rows(project, None, None, true)? {
        let agent = decode_host_agent(&row).ok_or_else(|| {
            host_error(
                ErrorCode::IntegrityFailure,
                "invalid worktree owner",
                "worktree_state_unknown",
            )
        })?;
        let Some(path) = agent.worktree.as_ref() else {
            continue;
        };
        let resolved = match state.filesystem().real_path(path) {
            Ok(value) => value,
            Err(error) if error.code == ErrorCode::NotFound && agent.status == "RETIRED" => {
                continue;
            }
            Err(error) => return Err(error),
        };
        let key = if cfg!(windows) {
            PathBuf::from(resolved.to_string_lossy().to_lowercase())
        } else {
            resolved
        };
        let tree = trees.entry(key).or_insert_with(|| Tree {
            path: path.clone(),
            owners: Owners::new(),
        });
        tree.owners.insert(agent.id.clone(), agent);
    }
    Ok(trees)
}

fn keep(
    kept: &mut Vec<crate::ops_retention_host::KeptWorktree>,
    path: std::path::PathBuf,
    reason: crate::ops_retention_host::WorktreeKeptReason,
    agent_id: Option<String>,
    busy: Option<bool>,
) {
    kept.push(crate::ops_retention_host::KeptWorktree {
        path,
        reason,
        busy,
        agent_id,
    });
}

/// Folders in one project's seat-copy folder that no seat owns, at most.
const ORPHAN_SCAN_MOST: usize = 128;

fn unknown_seat_copies(
    state: &dyn StatePorts,
    data_dir: &Path,
    project: &str,
    trees: &BTreeMap<PathBuf, Tree>,
) -> Vec<PathBuf> {
    if project.is_empty()
        || project == "."
        || project == ".."
        || project == "projects"
        || project.contains(['/', '\\'])
    {
        return Vec::new();
    }
    let mut found = unknown_in(
        state,
        wefton_foundation::core_path_key::writer_worktree_root(data_dir, project),
        trees,
        false,
    );
    if found.len() < ORPHAN_SCAN_MOST && wefton_foundation::core_ids::validate_id(project).is_ok() {
        // The legacy parent can also hold unrelated project data.
        // Only our generated siblings are candidates there.
        found.extend(unknown_in(
            state,
            wefton_foundation::core_path_key::legacy_writer_worktree_root(data_dir, project),
            trees,
            true,
        ));
        found.truncate(ORPHAN_SCAN_MOST);
    }
    found
}

fn unknown_in(
    state: &dyn StatePorts,
    folder: PathBuf,
    trees: &BTreeMap<PathBuf, Tree>,
    legacy: bool,
) -> Vec<PathBuf> {
    // A folder that cannot be pinned or listed is none of this pass's business;
    // the next pass looks again.
    let mut orphans = Vec::new();
    let boundary = (|| -> Result<_, WeftonError> {
        let pin = state.filesystem().checked_path(&folder, false)?;
        let Some(identity) = pin.identity() else {
            pin.close()?;
            return Err(host_error(
                wefton_foundation::core_error::ErrorCode::NotFound,
                "seat-copy folder identity unknown",
                "worktree_state_unknown",
            ));
        };
        pin.check()?;
        let boundary = state.filesystem().acquire(&AcquisitionRequest {
            registered_source: folder.clone(),
            authorized_identity: identity,
        })?;
        pin.close()?;
        Ok(boundary)
    })();
    let Ok(boundary) = boundary else {
        return Vec::new();
    };
    let entries = boundary
        .list_entries_bounded(Path::new(""), 16_384, 4 * 1024 * 1024)
        .or_else(|error| {
            if error.code == wefton_foundation::core_error::ErrorCode::Unsupported {
                boundary.list_entries(Path::new(""))
            } else {
                Err(error)
            }
        })
        .unwrap_or_default();
    let _ = boundary.close();
    for entry in entries {
        if orphans.len() >= ORPHAN_SCAN_MOST {
            break;
        }
        // Only folders can be seat copies; a link is never followed.
        if entry.kind != ListedKind::Directory {
            continue;
        }
        if entry.name.components().count() != 1 || entry.name.file_name().is_none() {
            continue;
        }
        if legacy
            && entry
                .name
                .to_str()
                .and_then(wefton_foundation::core_path_key::fresh_worktree_parts)
                .is_none()
        {
            continue;
        }
        let path = folder.join(&entry.name);
        let key = state
            .filesystem()
            .real_path(&path)
            .unwrap_or_else(|_| path.clone());
        #[cfg(windows)]
        let key = PathBuf::from(key.to_string_lossy().to_lowercase());
        if !trees.contains_key(&key) {
            orphans.push(path);
        }
    }
    orphans
}

pub(super) fn prune_worktrees(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _process: &dyn wefton_execution_ports::process::ProcessPort,
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    _request: &crate::ops_retention_host::HostRetentionRequest,
) -> Result<
    crate::ops_retention_host::WorktreeRetentionResult,
    wefton_foundation::core_error::WeftonError,
> {
    use crate::ops_retention_host::{WorktreeRemovalFailure, WorktreeRetentionResult};
    let mut outcome = WorktreeRetentionResult {
        records: 0,
        bytes_before: 0,
        bytes_after: 0,
        removed: Vec::new(),
        kept: Vec::new(),
        kept_tasks: BTreeSet::new(),
        failed: Vec::new(),
        bound_reached: false,
        cache_records: 0,
        cache_bytes_removed: 0,
        skipped: None,
    };
    let days = worktree_days(&_request.project)?;
    let trees = inventory(_state, _agents, &_request.project.id)?;
    let tasks = task_protection(_state, &_request.project.id, &mut outcome.kept_tasks)?;
    if !_request.dry_run {
        crate::ops_retention_removal::recover_copies(
            _state,
            &_request.project.id,
            &_request.data_dir,
        )?;
    }
    let cutoff = _request
        .now
        .checked_sub(std::time::Duration::from_secs(days * 86_400))
        .ok_or_else(|| {
            host_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "retention clock out of range",
                "retention_time_out_of_range",
            )
        })?;
    let pre = PreLock {
        state: _state,
        process: _process,
        request: _request,
        tasks: &tasks,
        cutoff,
    };
    let mut budget = copy_keep::CopyBudget::default_pass();
    let mut reclaimed: u64 = 0;
    for (key, tree) in &trees {
        use wefton_foundation::fs_tree_size::{WalkBudget, measure_tree};
        let path = tree.path.clone();
        let measured = measure_tree(&path, WalkBudget::default());
        outcome.bound_reached |= measured.bound_reached;
        outcome.bytes_before = outcome.bytes_before.saturating_add(measured.bytes);
        let Some(agent) = tree.owners.values().next() else {
            continue;
        };
        let result = match pre.classify(agent, &path, tree, &trees, !_request.dry_run) {
            Err(error) => LockOutcome::Failed(failure_reason(&error)),
            Ok(Some(kept)) => LockOutcome::Kept(kept.reason),
            Ok(None) => pre.remove(_agents, key, tree, &mut budget, &mut outcome.kept_tasks),
        };
        match result {
            LockOutcome::Removed => {
                reclaimed = reclaimed.saturating_add(measured.bytes);
                outcome.removed.push(path);
            }
            LockOutcome::Kept(reason) => keep(
                &mut outcome.kept,
                path,
                reason,
                Some(agent.id.clone()),
                // A stale roster status says nothing about a running turn.
                // Missing activity evidence must not fail the cleanup pass.
                _state
                    .project_store(&_request.project.id)
                    .and_then(|store| {
                        crate::ops_retention_data::retention_busy(
                            store,
                            &_request.project.id,
                            &agent.id,
                        )
                    })
                    .ok(),
            ),
            LockOutcome::Failed(reason) => {
                outcome.failed.push(WorktreeRemovalFailure { path, reason })
            }
        }
    }
    // Only a provably disposable fresh allocation can leave this scan.
    // Unknown folders and all unfinished work stay and are reported.
    for orphan in unknown_seat_copies(_state, &_request.data_dir, &_request.project.id, &trees) {
        use wefton_foundation::fs_tree_size::{WalkBudget, measure_tree};
        let measured = measure_tree(&orphan, WalkBudget::default());
        outcome.bound_reached |= measured.bound_reached;
        outcome.bytes_before = outcome.bytes_before.saturating_add(measured.bytes);
        if _request.dry_run {
            keep(&mut outcome.kept, orphan, Reason::SeatUnknown, None, None);
            continue;
        }
        #[cfg(target_os = "linux")]
        if fresh_orphan::remove(&pre, _agents, &orphan, &mut budget).is_some() {
            reclaimed = reclaimed.saturating_add(measured.bytes);
            outcome.removed.push(orphan);
            continue;
        }
        match pre.note_orphan(&orphan, measured.bytes) {
            Ok(()) => keep(&mut outcome.kept, orphan, Reason::SeatUnknown, None, None),
            Err(error) => outcome.failed.push(WorktreeRemovalFailure {
                path: orphan,
                reason: failure_reason(&error),
            }),
        }
    }
    outcome.records = outcome
        .removed
        .len()
        .checked_add(outcome.kept.len())
        .and_then(|count| count.checked_add(outcome.failed.len()))
        .and_then(|count| u64::try_from(count).ok())
        .ok_or_else(|| {
            host_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "worktree count out of range",
                "out_of_range",
            )
        })?;
    outcome.bytes_after = outcome.bytes_before.saturating_sub(reclaimed);
    Ok(outcome)
}

enum LockOutcome {
    Removed,
    Kept(crate::ops_retention_host::WorktreeKeptReason),
    Failed(String),
}

fn failure_reason(error: &wefton_foundation::core_error::WeftonError) -> String {
    use wefton_foundation::core_error::JsonValue;
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) if !reason.is_empty() => reason.clone(),
        _ => error.message.clone(),
    }
}

struct PreLock<'a> {
    state: &'a dyn wefton_state_ports::store::StatePorts,
    process: &'a dyn wefton_execution_ports::process::ProcessPort,
    request: &'a crate::ops_retention_host::HostRetentionRequest,
    tasks: &'a TaskProtection,
    cutoff: std::time::SystemTime,
}

impl<'a> PreLock<'a> {
    // gitrepo-reviewed: copy
    fn copy<'b>(&'b self, root: &'b Path, path: &'b Path) -> Result<SeatCopy<'b>, WeftonError> {
        let row = self
            .state
            .store()
            .get("projects", &self.request.project.id)?;
        let verified = row
            .as_ref()
            .and_then(|row| wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields));
        let record = match self.request.project.repo.as_deref() {
            Some(repo) => wefton_foundation::git_repo::GitRepo::project_record_or_legacy(
                verified,
                std::path::Path::new(repo),
            ),
            None => wefton_foundation::git_repo::GitRepo::wefton_made(),
        };
        Ok(SeatCopy {
            state: self.state,
            process: self.process,
            root,
            path,
            record,
        })
    }

    /// Save the copy's work in the project's repository, then remove the folder.
    fn remove_copy(
        &self,
        agent: &HostAgentRow,
        path: &Path,
        locks: &[Box<dyn AgentLockHandle>],
    ) -> Result<(), WeftonError> {
        let root = self.state.filesystem().real_path(Path::new("."))?;
        let repo = self
            .request
            .project
            .repo
            .as_deref()
            .map(Path::new)
            .ok_or_else(|| {
                host_error(
                    wefton_foundation::core_error::ErrorCode::NotFound,
                    "project repository missing",
                    "not_found",
                )
            })?;
        let copy = self.copy(&root, path)?;
        let bytes = wefton_foundation::fs_tree_size::measure_tree(
            path,
            wefton_foundation::fs_tree_size::WalkBudget::default(),
        )
        .bytes;
        let pin = self.state.filesystem().checked_path(path, false)?;
        let identity = pin.identity().ok_or_else(|| {
            host_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "Copy identity unavailable",
                "copy_state_unknown",
            )
        })?;
        pin.check()?;
        // A previous save says nothing about today's folder. Only a private
        // retirement already renamed out of the workspace can be resumed.
        let save = copy.keep_commits(repo, &agent.id, self.request.now)?;
        {
            let refs = &save.refs;
            // Said before anything goes: from here on the folder holds nothing of its own.
            copy_keep::audit_removed(
                self.state,
                &self.request.actor,
                &agent.id,
                path,
                bytes,
                refs,
                repo,
            )?;
            copy_keep::record_removed(
                self.state,
                &self.request.project.id,
                path,
                bytes,
                refs,
                &copy_keep::restore_commands(repo, &agent.id, refs),
                self.request.now,
            )?;
        }
        pin.check()?;
        if !copy.is_independent()?
            || copy
                .held_back(
                    &self.request.project.policy,
                    agent.retired_at,
                    self.request.now,
                )?
                .is_some()
            || !copy.unchanged_since_save(&save)?
            || locks
                .iter()
                .any(|lock| !lock.is_held() || lock.lost() || lock.heartbeat().is_err())
        {
            return Err(host_error(
                wefton_foundation::core_error::ErrorCode::Conflict,
                "Copy changed while saving",
                "copy_changed",
            ));
        }
        pin.close()?;
        crate::ops_retention_removal::remove_copy(
            self.state,
            &self.request.project.id,
            &self.request.data_dir,
            path,
            &identity,
        )?;
        copy_keep::bound_kept_refs(self.process, &root, repo, self.request.now, &copy.record)
    }

    fn is_copy(&self, path: &Path) -> Result<bool, WeftonError> {
        let root = self.state.filesystem().real_path(Path::new("."))?;
        self.copy(&root, path)?.is_independent()
    }

    fn protected_alias(&self, path: &std::path::Path, other: &std::path::Path) -> bool {
        same_protected_path(self.state.filesystem(), path, other).unwrap_or(true)
            || same_protected_path(self.state.filesystem(), other, path).unwrap_or(true)
    }

    /// What a tree is: a seat's own copy carries what keeps it and the ignored
    /// files when those keep it, so the sweep record and the tell need no
    /// second look. `record` writes them; a dry run only looks.
    fn classify(
        &self,
        agent: &HostAgentRow,
        path: &Path,
        tree: &Tree,
        trees: &BTreeMap<PathBuf, Tree>,
        record: bool,
    ) -> Result<Option<Classified>, WeftonError> {
        let found = self.classify_inner(agent, path, tree, trees)?;
        if record
            && let Some(kept) = found.as_ref()
            && kept.copy
        {
            self.note_kept(agent, path, kept)?;
        }
        Ok(found)
    }

    fn classify_inner(
        &self,
        agent: &HostAgentRow,
        path: &Path,
        tree: &Tree,
        trees: &BTreeMap<PathBuf, Tree>,
    ) -> Result<Option<Classified>, WeftonError> {
        use crate::ops_cleanup::worktree_protection;
        use crate::ops_retention_host::WorktreeKeptReason;
        if agent.status != "RETIRED" {
            return Ok(Some(Classified::plain(WorktreeKeptReason::AgentActive)));
        }
        if let Some(repo) = self
            .request
            .project
            .repo
            .as_deref()
            .filter(|repo| !repo.is_empty())
            && self.protected_alias(path, std::path::Path::new(repo))
        {
            return Ok(Some(Classified::plain(WorktreeKeptReason::AgentActive)));
        }
        if trees.values().any(|other| {
            other.owners.values().any(|a| a.status != "RETIRED")
                && self.protected_alias(path, &other.path)
        }) {
            return Ok(Some(Classified::plain(WorktreeKeptReason::AgentActive)));
        }
        if !crate::ops_cleanup::inside_writer_worktree_roots(
            self.state,
            path,
            &self.request.data_dir,
            Some(self.request.project.id.as_str()),
        ) {
            return Ok(Some(Classified::plain(
                WorktreeKeptReason::WorktreeStateUnknown,
            )));
        }
        let root = match self.state.filesystem().real_path(std::path::Path::new(".")) {
            Ok(root) => root,
            Err(_) => {
                return Ok(Some(Classified::plain(WorktreeKeptReason::GitUnavailable)));
            }
        };
        // A seat's own copy goes when the seat is retired: its work is saved first,
        // so changes and commits of its own do not keep it.
        let copy = self.copy(&root, path)?;
        if matches!(copy.is_independent(), Ok(true)) {
            if let Some(reason) = owner_protection(tree, self.request.now, self.tasks) {
                return Ok(Some(Classified::copy(reason)));
            }
            return match copy.held_back(
                &self.request.project.policy,
                agent.retired_at,
                self.request.now,
            ) {
                Ok(hold) => Ok(hold.map(|held| Classified {
                    reason: held.reason,
                    copy: true,
                    ignored: held.ignored,
                    ignored_total: held.ignored_total,
                })),
                Err(error) if wefton_execution_ports::process::is_spawn_uncertain(&error) => {
                    Err(error)
                }
                Err(_) => Ok(Some(Classified::copy(WorktreeKeptReason::GitUnavailable))),
            };
        }
        if let Some(reason) = owner_protection(tree, self.cutoff, self.tasks) {
            return Ok(Some(Classified::plain(reason)));
        }
        let whose =
            crate::ops_cleanup::whose_for_leftover(path, self.request.project.repo.as_deref());
        match crate::ops_cleanup::git_dirty(self.process, &root, path, &whose) {
            Ok(false) => {}
            Ok(true) => {
                return Ok(Some(Classified::plain(
                    WorktreeKeptReason::UncommittedChanges,
                )));
            }
            Err(error) if wefton_execution_ports::process::is_spawn_uncertain(&error) => {
                return Err(error);
            }
            Err(_) => {
                return Ok(Some(Classified::plain(WorktreeKeptReason::GitUnavailable)));
            }
        }
        let (item, probe) = protection_probe(self.request, agent, path);
        match worktree_protection(self.state, self.process, &probe, &item) {
            Ok(None) => Ok(None),
            Ok(Some(crate::ops_cleanup::CleanupSkipReason::UnmergedOrUnpushedCommits)) => Ok(Some(
                Classified::plain(WorktreeKeptReason::UnmergedOrUnpushedCommits),
            )),
            Ok(Some(_)) | Err(_) => Ok(Some(Classified::plain(WorktreeKeptReason::GitUnavailable))),
        }
    }

    /// Remember a copy that stays and why; ignored files are told with their
    /// names and sizes, once per copy.
    fn note_kept(
        &self,
        agent: &HostAgentRow,
        path: &Path,
        kept: &Classified,
    ) -> Result<(), WeftonError> {
        use crate::ops_retention_host::WorktreeKeptReason;
        let project = &self.request.project.id;
        let bytes = wefton_foundation::fs_tree_size::measure_tree(
            path,
            wefton_foundation::fs_tree_size::WalkBudget::default(),
        )
        .bytes;
        let cause = copy_keep::reason_code(&kept.reason);
        if matches!(
            kept.reason,
            WorktreeKeptReason::IgnoredFiles | WorktreeKeptReason::StagedChanges
        ) && !copy_keep::tell_once(self.state, project, cause, path)
        {
            copy_keep::audit_waiting(
                self.state,
                &self.request.actor,
                Some(&agent.id),
                path,
                cause,
                &kept.ignored,
                kept.ignored_total,
            )?;
        }
        let detail = if kept.reason == WorktreeKeptReason::IgnoredFiles {
            copy_keep::ignored_detail(&kept.ignored, kept.ignored_total)
        } else {
            String::new()
        };
        copy_keep::record_kept(
            self.state,
            project,
            path,
            bytes,
            &kept.reason,
            &detail,
            self.request.now,
        )
    }

    /// Remember a copy that stays for a reason decided outside `classify`.
    fn note_reason(
        &self,
        agent: &HostAgentRow,
        path: &Path,
        reason: crate::ops_retention_host::WorktreeKeptReason,
    ) -> Result<(), WeftonError> {
        self.note_kept(
            agent,
            path,
            &Classified {
                reason,
                copy: true,
                ignored: Vec::new(),
                ignored_total: 0,
            },
        )
    }

    /// Remember a folder no seat owns: keep and tell, never removed.
    fn note_orphan(&self, path: &Path, bytes: u64) -> Result<(), WeftonError> {
        use crate::ops_retention_host::WorktreeKeptReason;
        let project = &self.request.project.id;
        if !copy_keep::tell_once(self.state, project, "seat-unknown", path) {
            copy_keep::audit_waiting(
                self.state,
                &self.request.actor,
                None,
                path,
                "seat-unknown",
                &[],
                0,
            )?;
        }
        copy_keep::record_kept(
            self.state,
            project,
            path,
            bytes,
            &WorktreeKeptReason::SeatUnknown,
            "",
            self.request.now,
        )
    }

    /// Remember a copy whose work could not be saved: it stays, and the
    /// record carries why. Best effort only here: a failure is already being
    /// reported, and a broken note must not mask it.
    fn note_failed(&self, path: &Path, reason: &str) {
        let _ = copy_keep::record_failed(
            self.state,
            &self.request.project.id,
            path,
            reason,
            self.request.now,
        );
        if !copy_keep::tell_once(self.state, &self.request.project.id, "unsavable", path) {
            let _ = copy_keep::audit_waiting(
                self.state,
                &self.request.actor,
                None,
                path,
                "unsavable",
                &[],
                0,
            );
        }
    }
}

/// What a tree is: a seat's own copy (`copy`) carries the ignored files when
/// those keep it.
struct Classified {
    reason: crate::ops_retention_host::WorktreeKeptReason,
    copy: bool,
    ignored: Vec<copy_keep::IgnoredFile>,
    ignored_total: usize,
}

impl Classified {
    fn plain(reason: crate::ops_retention_host::WorktreeKeptReason) -> Self {
        Self {
            reason,
            copy: false,
            ignored: Vec::new(),
            ignored_total: 0,
        }
    }

    fn copy(reason: crate::ops_retention_host::WorktreeKeptReason) -> Self {
        Self {
            reason,
            copy: true,
            ignored: Vec::new(),
            ignored_total: 0,
        }
    }
}

fn protection_probe(
    request: &crate::ops_retention_host::HostRetentionRequest,
    agent: &HostAgentRow,
    path: &std::path::Path,
) -> (
    crate::ops_cleanup::LeftoverItem,
    crate::ops_cleanup::RemovalRequest,
) {
    use crate::ops_cleanup::{LeftoverItem, LeftoverKind, RemovalRequest};
    let item = LeftoverItem {
        kind: LeftoverKind::Worktree,
        agent_id: Some(agent.id.clone()),
        agent_name: None,
        project_id: Some(request.project.id.clone()),
        agent_ids: vec![agent.id.clone()],
        runtime: None,
        path: Some(path.to_path_buf()),
        name: None,
        run_scoped: None,
        // The record names the project, so the probe's git verifies the seat against it;
        // without it every retired seat looks unavailable.
        repo: request.project.repo.clone(),
        dirty: Some(false),
        bytes: None,
    };
    let probe = RemovalRequest {
        data_dir: request.data_dir.clone(),
        project_id: Some(request.project.id.clone()),
        actor: request.actor.clone(),
        force: false,
        agent_ids: None,
        kinds: Vec::new(),
        now: request.now,
    };
    (item, probe)
}

fn take_session_lock(
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    project_id: &str,
    agent_id: &str,
) -> Result<
    Box<dyn wefton_feature_ports::agents::AgentLockHandle>,
    wefton_foundation::core_error::WeftonError,
> {
    let request = wefton_feature_ports::agents::AgentLockRequest {
        project_id: project_id.to_string(),
        agent_id: agent_id.to_string(),
        kind: "session".to_string(),
        pid: 0,
        heartbeat_ms: 5_000,
        stale_ms: 120_000,
    };
    _agents.wait_agent_lock(&request, std::time::Duration::from_secs(2))
}

fn owner_protection(
    tree: &Tree,
    cutoff: std::time::SystemTime,
    tasks: &TaskProtection,
) -> Option<Reason> {
    for owner in tree.owners.values() {
        if owner.status != "RETIRED" {
            return Some(Reason::AgentActive);
        }
        if owner.retired_at.is_none_or(|at| at > cutoff) {
            return Some(Reason::WithinRetentionPeriod);
        }
        if tasks.unknown_assignee || tasks.uncertain.contains(&owner.id) {
            return Some(Reason::WorktreeStateUnknown);
        }
        if tasks.open.contains(&owner.id) {
            return Some(Reason::OpenTask);
        }
    }
    None
}

impl PreLock<'_> {
    fn remove(
        &self,
        agents: &dyn AgentService,
        key: &Path,
        tree: &Tree,
        budget: &mut copy_keep::CopyBudget,
        kept_tasks: &mut BTreeSet<String>,
    ) -> LockOutcome {
        let mut locks = Vec::new();
        let outcome = self.with_owners(agents, key, tree, &mut locks, budget, kept_tasks);
        for lock in locks {
            let _ = lock.release();
        }
        outcome
    }

    fn with_owners(
        &self,
        agents: &dyn AgentService,
        key: &Path,
        tree: &Tree,
        locks: &mut Vec<Box<dyn AgentLockHandle>>,
        budget: &mut copy_keep::CopyBudget,
        kept_tasks: &mut BTreeSet<String>,
    ) -> LockOutcome {
        let project = &self.request.project.id;
        let unknown = || LockOutcome::Kept(Reason::WorktreeStateUnknown);
        if self
            .request
            .project
            .repo
            .as_deref()
            .is_none_or(str::is_empty)
        {
            return unknown();
        }
        if self.request.dry_run {
            return LockOutcome::Removed;
        }
        // Owners are sorted by id so overlapping passes take locks in the same order.
        for id in tree.owners.keys() {
            let Ok(lock) = take_session_lock(agents, project, id) else {
                return unknown();
            };
            locks.push(lock);
        }
        for id in tree.owners.keys() {
            match status_still_retired(agents, id) {
                Ok(true) => (),
                Ok(false) => return LockOutcome::Kept(Reason::AgentActive),
                Err(_) => return unknown(),
            }
        }
        let Ok(current) = inventory(self.state, agents, project) else {
            return unknown();
        };
        let Some(now) = current.get(key) else {
            return unknown();
        };
        if now.path != tree.path || now.owners.keys().ne(tree.owners.keys()) {
            return unknown();
        }
        let tasks = match task_protection(self.state, project, kept_tasks) {
            Ok(tasks) => tasks,
            Err(error) => return LockOutcome::Failed(failure_reason(&error)),
        };
        let check = PreLock {
            tasks: &tasks,
            ..*self
        };
        let Some(agent) = now.owners.values().next() else {
            return unknown();
        };
        match check.classify(agent, &tree.path, now, &current, true) {
            Ok(None) => (),
            Ok(Some(kept)) => return LockOutcome::Kept(kept.reason),
            Err(error) => return LockOutcome::Failed(failure_reason(&error)),
        }
        if locks
            .iter()
            .any(|lock| !lock.is_held() || lock.lost() || lock.heartbeat().is_err())
        {
            return unknown();
        }
        let copy = match check.is_copy(&tree.path) {
            Ok(copy) => copy,
            Err(error) => return LockOutcome::Failed(failure_reason(&error)),
        };
        let removed = if copy {
            match copy_keep::may_start(self.state, project, self.request.now) {
                Ok(false) => {
                    return match self.note_reason(agent, &tree.path, Reason::FirstPass) {
                        Ok(()) => LockOutcome::Kept(Reason::FirstPass),
                        Err(error) => LockOutcome::Failed(failure_reason(&error)),
                    };
                }
                Err(error) => Err(error),
                Ok(true) => {
                    if !budget.take() {
                        // This pass spent its time or number; the next pass goes on.
                        return match self.note_reason(agent, &tree.path, Reason::Deferred) {
                            Ok(()) => LockOutcome::Kept(Reason::Deferred),
                            Err(error) => LockOutcome::Failed(failure_reason(&error)),
                        };
                    }
                    self.remove_copy(agent, &tree.path, locks)
                }
            }
        } else {
            remove_host_worktree(self.process, self.request, &tree.path)
        };
        match removed {
            Ok(()) => LockOutcome::Removed,
            Err(error) if wefton_execution_ports::process::is_spawn_uncertain(&error) => {
                LockOutcome::Failed("spawn_uncertain".into())
            }
            Err(error) => {
                let reason = failure_reason(&error);
                if copy {
                    // The copy stays; the record carries why.
                    self.note_failed(&tree.path, &reason);
                }
                LockOutcome::Failed(reason)
            }
        }
    }
}

fn status_still_retired(
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    agent_id: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    match _agents.get_agent(agent_id)? {
        JsonValue::Object(fields) => Ok(matches!(
            fields.get("status"),
            Some(JsonValue::String(status)) if status == "RETIRED"
        )),
        _ => Ok(false),
    }
}

fn remove_host_worktree(
    _process: &dyn wefton_execution_ports::process::ProcessPort,
    _request: &crate::ops_retention_host::HostRetentionRequest,
    path: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let Some(repo) = _request
        .project
        .repo
        .as_deref()
        .filter(|repo| !repo.is_empty())
    else {
        return Err(host_error(
            wefton_foundation::core_error::ErrorCode::NotFound,
            "project repository missing",
            "not_found",
        ));
    };
    crate::ops_cleanup::remove_git_worktree(_process, std::path::Path::new(repo), path, false)
}
