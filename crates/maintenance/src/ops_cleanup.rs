#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeftoverKind {
    State,
    Volume,
    Worktree,
    Container,
}

pub fn leftover_kinds() -> Vec<crate::ops_cleanup::LeftoverKind> {
    vec![
        LeftoverKind::State,
        LeftoverKind::Volume,
        LeftoverKind::Worktree,
        LeftoverKind::Container,
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupSkipReason {
    NotOwnedByRetiredAgent,
    OutsideDataDir,
    NotAFolder,
    UnknownContainerState,
    InUse,
    EngineUnavailable,
    SharedWithLiveAgent,
    NoProjectRepo,
    ProjectRepo,
    SharedOutsideDataDir,
    NotAGitWorktree,
    Dirty,
    UnmergedOrUnpushedCommits,
    KeepState,
    RemoveFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverItem {
    pub kind: crate::ops_cleanup::LeftoverKind,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub project_id: Option<String>,
    pub agent_ids: Vec<String>,
    pub runtime: Option<String>,
    pub path: Option<std::path::PathBuf>,
    pub name: Option<String>,
    pub run_scoped: Option<bool>,
    pub repo: Option<String>,
    pub dirty: Option<bool>,
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedLeftover {
    pub item: crate::ops_cleanup::LeftoverItem,
    pub reason: crate::ops_cleanup::CleanupSkipReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedLeftover {
    pub item: crate::ops_cleanup::LeftoverItem,
    pub branch: Option<String>,
    /// Refs under `refs/wefton/kept/` that keep uncommitted work a
    /// `--force` removal would otherwise destroy. Empty when nothing
    /// needed keeping.
    pub kept: Vec<String>,
}

/// The agent label inside a kept ref. Sanitized to one safe ref
/// component, so any seat name yields a valid ref; the audit record
/// carries the full agent id beside it.
pub(crate) fn keep_agent_label(item: &LeftoverItem) -> String {
    let raw = item
        .agent_id
        .clone()
        .or_else(|| item.agent_name.clone())
        .unwrap_or_else(|| "agent".to_string());
    let mut label: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    label.truncate(64);
    let label = label.trim_matches(['.', '-']).to_string();
    if label.is_empty() {
        "agent".to_string()
    } else {
        label
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetiredAgentLabel {
    pub agent_id: String,
    pub agent_name: Option<String>,
    pub project_id: Option<String>,
    pub runtime: Option<String>,
    pub retired_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverTotals {
    pub count: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverListing {
    pub data_dir: std::path::PathBuf,
    pub project_id: Option<String>,
    pub agents: Vec<crate::ops_cleanup::RetiredAgentLabel>,
    pub leftovers: Vec<crate::ops_cleanup::LeftoverItem>,
    pub skipped: Vec<crate::ops_cleanup::SkippedLeftover>,
    pub volumes_checked: bool,
    pub totals: crate::ops_cleanup::LeftoverTotals,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverQuery {
    pub data_dir: std::path::PathBuf,
    pub project_id: Option<String>,
    pub agent_ids: Option<Vec<String>>,
    pub kinds: Vec<crate::ops_cleanup::LeftoverKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalRequest {
    pub data_dir: std::path::PathBuf,
    pub project_id: Option<String>,
    pub actor: String,
    pub force: bool,
    pub agent_ids: Option<Vec<String>>,
    pub kinds: Vec<crate::ops_cleanup::LeftoverKind>,
    /// The caller supplies the clock: this crate never reads it itself.
    pub now: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupResult {
    pub removed: Vec<crate::ops_cleanup::RemovedLeftover>,
    pub skipped: Vec<crate::ops_cleanup::SkippedLeftover>,
    pub failed: u64,
    /// Recovery refs for worktrees whose removal may have partially succeeded.
    pub failed_kept: Vec<String>,
    pub listing: crate::ops_cleanup::LeftoverListing,
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_execution_ports::process::ProcessPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary,
};
use wefton_state_ports::store::{StatePorts, StoredRecord};

#[path = "ops_cleanup_listing.rs"]
mod listing;
pub use listing::list_retired_leftovers;

pub fn remove_retired_leftovers(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _process: &dyn wefton_execution_ports::process::ProcessPort,
    _engine: Option<&dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    _request: &crate::ops_cleanup::RemovalRequest,
) -> Result<crate::ops_cleanup::CleanupResult, wefton_foundation::core_error::WeftonError> {
    // Cleanup waits for the leader, `--force` included: the flag is the
    // explicit confirmation, and the request (kinds, agents, project) scopes
    // what is removed. Only retired leftovers are ever removed.
    let project = _request.project_id.as_deref();
    crate::ops_retention_data::authorize_scoped_leader(
        _state,
        _agents,
        project,
        &_request.actor,
        _request.now,
        "cleanup remove",
    )?;
    let query = LeftoverQuery {
        data_dir: _request.data_dir.clone(),
        project_id: _request.project_id.clone(),
        agent_ids: _request.agent_ids.clone(),
        kinds: _request.kinds.clone(),
    };
    let listing = list_retired_leftovers(_state, _process, _engine, &query)?;
    let mut result = CleanupResult {
        removed: Vec::new(),
        skipped: listing.skipped.clone(),
        failed: 0,
        failed_kept: Vec::new(),
        listing,
    };
    for skipped in &result.listing.skipped {
        if skipped.item.agent_id.is_some()
            && matches!(
                skipped.reason,
                CleanupSkipReason::UnknownContainerState
                    | CleanupSkipReason::KeepState
                    | CleanupSkipReason::SharedWithLiveAgent
                    | CleanupSkipReason::SharedOutsideDataDir
            )
        {
            defer_until_reconciled(
                _state,
                _process,
                _request,
                &skipped.item,
                Some(&skipped.reason),
            )?;
        }
    }
    for item in &result.listing.leftovers {
        let ids: Vec<String> = if item.agent_ids.is_empty() {
            item.agent_id.iter().cloned().collect()
        } else {
            item.agent_ids.clone()
        };
        let mut locks = removal::CleanupLocks::default();
        let mut eligible = true;
        let mut ids = ids;
        ids.sort();
        ids.dedup();
        for id in &ids {
            let lock_request = wefton_feature_ports::agents::AgentLockRequest {
                project_id: item.project_id.clone().unwrap_or_default(),
                agent_id: id.clone(),
                kind: "cleanup".to_string(),
                pid: 0,
                heartbeat_ms: 5_000,
                stale_ms: 120_000,
            };
            match _agents.wait_agent_lock(&lock_request, std::time::Duration::ZERO) {
                Ok(lock) if lock.is_held() && !lock.lost() => locks.0.push(lock),
                Ok(lock) => {
                    let _ = lock.release();
                    eligible = false;
                    break;
                }
                Err(_) => {
                    eligible = false;
                    break;
                }
            }
        }
        let mut keep_state = false;
        if eligible {
            for id in &ids {
                let found = match item.project_id.as_deref() {
                    Some(project_id) => _state.project_store(project_id)?.get("agents", id)?,
                    None => None,
                };
                match found {
                    Some(a)
                        if item.kind == LeftoverKind::State
                            && in_scope(&a, &query)
                            && text(&a, "projectId") == item.project_id.as_deref()
                            && matches!(a.fields.get("keepState"), Some(JsonValue::Bool(true))) =>
                    {
                        keep_state = true;
                        eligible = false;
                        break;
                    }
                    Some(a)
                        if in_scope(&a, &query)
                            && text(&a, "projectId") == item.project_id.as_deref() => {}
                    _ => {
                        eligible = false;
                        break;
                    }
                }
            }
            if item.kind == LeftoverKind::Worktree {
                let rows = agent_rows(_state, None)?;
                eligible &= !rows.iter().any(|a| {
                    text(a, "status") != Some("RETIRED")
                        && text(a, "worktree").is_some_and(|p| {
                            item.path
                                .as_ref()
                                .is_some_and(|q| same_resolved(_state, Path::new(p), q))
                        })
                });
            }
        }
        eligible &= locks.0.iter().all(|lock| lock.is_held() && !lock.lost());
        let mut kept = Vec::new();
        let mut observation_error = None;
        let outcome = if keep_state {
            Ok(Err(CleanupSkipReason::KeepState))
        } else if !eligible || ids.is_empty() {
            Ok(Err(CleanupSkipReason::NotOwnedByRetiredAgent))
        } else {
            let protection = worktree_protection(_state, _process, _request, item);
            let observed = protection.and_then(|reason| {
                defer_until_reconciled(_state, _process, _request, item, reason.as_ref())
                    .map(|intent| (intent, reason))
            });
            match observed {
                Ok((Some(intent), _)) => {
                    let result = open_boundary(_state, &_request.data_dir).and_then(|boundary| {
                        let (unknown, holds) =
                            listing::container_holds(&*boundary, _engine.is_some());
                        boundary.close()?;
                        if unknown || ids.iter().any(|id| holds.contains(id)) {
                            return Ok(Err(CleanupSkipReason::UnknownContainerState));
                        }
                        delete_item(_state, _process, _request, item, &intent, &locks, &mut kept)
                    });
                    let outcome = match &result {
                        Ok(Ok(_)) => "removed".to_string(),
                        Ok(Err(reason)) => format!("skipped:{}", skip_text(reason)),
                        Err(_) => "failed".to_string(),
                    };
                    let mut data =
                        BTreeMap::from([("result".to_string(), JsonValue::String(outcome))]);
                    // Git can report failure after deleting files. Name the
                    // recovery refs even when removal or closing the pin failed.
                    if !kept.is_empty() {
                        data.insert(
                            "keptRefs".into(),
                            JsonValue::Array(kept.iter().cloned().map(JsonValue::String).collect()),
                        );
                        if let Some(repo) = item.repo.as_deref() {
                            let restore: Vec<JsonValue> =
                                crate::ops_retention_host::worktrees::copy_keep::restore_commands(
                                    Path::new(repo),
                                    &keep_agent_label(item),
                                    &kept,
                                )
                                .into_iter()
                                .map(JsonValue::String)
                                .collect();
                            data.insert("restore".into(), JsonValue::Array(restore));
                        }
                    }
                    match audit_cleanup(_state, _request, item, "cleanup.outcome", data) {
                        Ok(()) => result,
                        Err(error) => Err(error),
                    }
                }
                Ok((None, Some(reason))) => Ok(Err(reason)),
                Ok((None, None)) => Err(cleanup_error(
                    ErrorCode::Unsupported,
                    "cleanup intent unavailable",
                    "cleanup_intent_unavailable",
                )),
                Err(error) => {
                    observation_error = Some(error);
                    Ok(Err(CleanupSkipReason::RemoveFailed))
                }
            }
        };
        drop(locks);
        if let Some(error) = observation_error {
            return Err(error);
        }
        match outcome {
            Ok(Ok(branch)) => result.removed.push(RemovedLeftover {
                item: item.clone(),
                branch,
                kept,
            }),
            Ok(Err(reason)) => result.skipped.push(SkippedLeftover {
                item: item.clone(),
                reason,
            }),
            Err(_) => {
                result.failed += 1;
                result.failed_kept.extend(kept);
                result.skipped.push(SkippedLeftover {
                    item: item.clone(),
                    reason: CleanupSkipReason::RemoveFailed,
                });
            }
        }
    }
    audit_cleanup_summary(_state, _request, &result)?;
    Ok(result)
}

#[path = "ops_cleanup_remove.rs"]
mod removal;
use removal::{audit_cleanup_summary, delete_item, labelled_item};

pub(crate) fn worktree_protection(
    state: &dyn StatePorts,
    process: &dyn ProcessPort,
    request: &RemovalRequest,
    item: &LeftoverItem,
) -> Result<Option<CleanupSkipReason>, WeftonError> {
    if item.kind != LeftoverKind::Worktree {
        return Ok(None);
    }
    if item.dirty == Some(true) && !request.force {
        return Ok(Some(CleanupSkipReason::Dirty));
    }
    let path = item.path.as_deref().ok_or_else(|| {
        cleanup_error(
            ErrorCode::InvalidInput,
            "worktree path missing",
            "invalid_path",
        )
    })?;
    let root = state.filesystem().real_path(Path::new("."))?;
    let whose = whose_for_leftover(path, item.repo.as_deref());
    let refs = git_output_at(
        process,
        &root,
        path,
        &["branch", "-r", "--contains", "HEAD"],
        &whose,
    )?;
    if refs.trim().is_empty() {
        return Ok(Some(CleanupSkipReason::UnmergedOrUnpushedCommits));
    }
    // A seat may be an independent clone. Git worktree remove can only
    // remove a linked checkout. The copy retention pass owns clones.
    Ok(state
        .filesystem()
        .readable_dir(&path.join(".git"))?
        .then_some(CleanupSkipReason::NotAGitWorktree))
}

struct CleanupIntent {
    identity: EntryIdentity,
    head: Option<String>,
}

#[path = "ops_cleanup_audit.rs"]
mod audit;
use audit::{audit_cleanup, defer_until_reconciled};

pub fn remove_git_worktree(
    _process: &dyn wefton_execution_ports::process::ProcessPort,
    _repo: &std::path::Path,
    _path: &std::path::Path,
    _force: bool,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    remove_git_worktree_at(_process, Path::new("."), _repo, _path, _force)
}

// gitrepo-reviewed: remove_git_worktree_at
fn remove_git_worktree_at(
    _process: &dyn ProcessPort,
    cwd: &Path,
    _repo: &Path,
    _path: &Path,
    _force: bool,
) -> Result<(), WeftonError> {
    let path = path_text(_path)?;
    // Whether anything would be lost is read inside the confinement, which git's own check
    // during the removal would not be. The removal itself then only deletes. No row is
    // read here: a plain folder counts as the legacy road.
    let whose = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(None, _repo);
    if !_force && git_dirty(_process, cwd, _path, &whose)? {
        return Err(cleanup_error(
            ErrorCode::Conflict,
            "worktree has changes that are not committed / 工作樹有尚未提交的變更",
            "worktree_dirty",
        ));
    }
    let args = ["worktree", "remove", "--force", path];
    git_output_at(_process, cwd, _repo, &args, &whose).map(|_| ())
}

pub fn size_text(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return "size not measured".to_string();
    };
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    let bits = value.to_bits();
    let significand = u128::from((bits & ((1_u64 << 52) - 1)) | (1_u64 << 52));
    let shift = 1075 - (bits >> 52) as u32;
    let tenths = (significand * 10 + (1_u128 << (shift - 1))) >> shift;
    format!("{}.{:01} {}", tenths / 10, tenths % 10, units[unit])
}

pub fn format_leftovers(
    _listing: &crate::ops_cleanup::LeftoverListing,
    _command: &str,
) -> Vec<String> {
    let scope = _listing
        .project_id
        .as_ref()
        .map(|p| format!(" (project {p})"))
        .unwrap_or_default();
    let mut lines = Vec::new();
    if _listing.leftovers.is_empty() && _listing.skipped.is_empty() {
        lines.push(format!(
            "No leftovers of retired agents in {}{scope}.",
            _listing.data_dir.display()
        ));
    } else {
        lines.push(format!(
            "Leftovers in {}{scope}:",
            _listing.data_dir.display()
        ));
        lines.extend(_listing.leftovers.iter().map(labelled_item));
        if !_listing.skipped.is_empty() {
            lines.push("Skipped (never deleted):".to_string());
            lines.extend(
                _listing
                    .skipped
                    .iter()
                    .map(|s| format!("{}: {}", labelled_item(&s.item), skip_text(&s.reason))),
            );
        }
        lines.push(format!(
            "Total: {} item(s), {} in state folders.",
            _listing.totals.count,
            size_text(Some(_listing.totals.bytes))
        ));
    }
    let dirty = _listing
        .leftovers
        .iter()
        .filter(|i| i.kind == LeftoverKind::Worktree && i.dirty == Some(true))
        .count();
    if dirty > 0 {
        lines.push(format!("Note: {dirty} worktree(s) have uncommitted changes and are kept unless --force is added; --force keeps them first under refs/wefton/kept/ in the project repository and names the kept ref."));
    }
    if !_listing.leftovers.is_empty() {
        lines.push("Nothing was deleted. To delete these, run:".to_string());
        lines.push(format!("  {_command}"));
    }
    lines
}

fn cleanup_error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    wefton_error(
        code,
        message,
        &BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn size_overflow() -> WeftonError {
    cleanup_error(
        ErrorCode::InvalidInput,
        "cleanup byte count out of range",
        "out_of_range",
    )
}

fn agent_rows(
    state: &dyn StatePorts,
    project_id: Option<&str>,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let mut rows = Vec::new();
    for project in state
        .store()
        .list("projects", &|p| project_id.is_none_or(|id| p.id == id))?
    {
        rows.extend(
            state
                .project_store(&project.id)?
                .list("agents", &|_| true)?,
        );
    }
    Ok(rows)
}

fn text<'a>(record: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match record.fields.get(key) {
        Some(JsonValue::String(s)) => Some(s),
        _ => None,
    }
}

fn in_scope(agent: &StoredRecord, query: &LeftoverQuery) -> bool {
    text(agent, "status") == Some("RETIRED")
        && text(agent, "projectId").is_some_and(|p| !p.is_empty())
        && query
            .project_id
            .as_deref()
            .is_none_or(|p| text(agent, "projectId") == Some(p))
        && query
            .agent_ids
            .as_ref()
            .is_none_or(|ids| ids.contains(&agent.id))
}

fn valid_agent_id(id: &str) -> bool {
    id.strip_prefix("agent_").is_some_and(|s| {
        s.len() == 32
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn blank_item(kind: LeftoverKind, owner: Option<&StoredRecord>) -> LeftoverItem {
    LeftoverItem {
        kind,
        agent_id: owner.map(|a| a.id.clone()),
        agent_name: owner.and_then(|a| text(a, "name")).map(str::to_string),
        project_id: owner.and_then(|a| text(a, "projectId")).map(str::to_string),
        agent_ids: Vec::new(),
        runtime: None,
        path: None,
        name: None,
        run_scoped: None,
        repo: None,
        dirty: None,
        bytes: None,
    }
}

pub(crate) fn open_boundary(
    state: &dyn StatePorts,
    root: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let pin = state.filesystem().checked_path(root, false)?;
    let identity = pin.identity().ok_or_else(|| {
        cleanup_error(ErrorCode::NotFound, "data directory not found", "not_found")
    })?;
    pin.check()?;
    let boundary = state.filesystem().acquire(&AcquisitionRequest {
        registered_source: root.to_path_buf(),
        authorized_identity: identity,
    })?;
    pin.close()?;
    Ok(boundary)
}

fn child_path(parent: &Path, child: &Path) -> Option<PathBuf> {
    if child.components().count() == 1 && child.file_name().is_some() {
        Some(parent.join(child))
    } else {
        None
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    use wefton_foundation::core_path_key::path_key;
    let platform = if cfg!(windows) { "win32" } else { "linux" };
    match (a.to_str(), b.to_str()) {
        (Some(a), Some(b)) => path_key(a, platform) == path_key(b, platform),
        _ => a == b,
    }
}

pub(crate) fn same_resolved(state: &dyn StatePorts, a: &Path, b: &Path) -> bool {
    let a = state
        .filesystem()
        .real_path(a)
        .unwrap_or_else(|_| a.to_path_buf());
    let b = state
        .filesystem()
        .real_path(b)
        .unwrap_or_else(|_| b.to_path_buf());
    same_path(&a, &b)
}

fn inside(child: &Path, parent: &Path) -> bool {
    child.ancestors().skip(1).any(|p| same_path(p, parent))
}

pub(crate) fn inside_resolved(state: &dyn StatePorts, child: &Path, parent: &Path) -> bool {
    match (
        state.filesystem().real_path(child),
        state.filesystem().real_path(parent),
    ) {
        (Ok(child), Ok(parent)) => inside(&child, &parent),
        _ => false,
    }
}

/// A writer worktree may live under the canonical `<data>/worktrees/` tree
/// or, for trees created before that layout, under the owning project's
/// legacy `<data>/<project>/` root. Anything else is outside the roots a
/// cleanup pass may touch.
pub(crate) fn inside_writer_worktree_roots(
    state: &dyn StatePorts,
    path: &Path,
    data_dir: &Path,
    project_id: Option<&str>,
) -> bool {
    if inside_resolved(
        state,
        path,
        &data_dir.join(wefton_foundation::core_path_key::WORKTREES_DIR_NAME),
    ) {
        return true;
    }
    let Some(project) = project_id.filter(|project| {
        !project.is_empty()
            && *project != "projects"
            && *project != "."
            && *project != ".."
            && !project.contains(['/', '\\'])
    }) else {
        return false;
    };
    inside_resolved(
        state,
        path,
        &wefton_foundation::core_path_key::legacy_writer_worktree_root(data_dir, project),
    )
}

fn safe_directory(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    root: &Path,
    rel: &Path,
) -> bool {
    let full = root.join(rel);
    boundary.read_link(rel).is_ok_and(|link| link.is_none()) && inside_resolved(state, &full, root)
}

fn path_text(path: &Path) -> Result<&str, WeftonError> {
    path.to_str().ok_or_else(|| {
        cleanup_error(
            ErrorCode::InvalidInput,
            "git path is not Unicode",
            "invalid_path",
        )
    })
}

fn git_repo_text(path: &Path) -> Result<String, WeftonError> {
    Ok(path_text(path)?.replace('\\', "/"))
}

fn deadline() -> wefton_contracts::platform_records::PlatformDeadline {
    wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "cleanup.git".to_string(),
        phase: "git".to_string(),
        remaining_ms: 5000,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    }
}

/// Whose repository a leftover cleanup call runs for: the scan record names the
/// project when it has one; otherwise the leftover verifies nothing, as before.
// gitrepo-reviewed: whose_for_leftover
pub(crate) fn whose_for_leftover(
    path: &Path,
    repo: Option<&str>,
) -> wefton_foundation::git_repo::GitRepo {
    match repo.filter(|repo| !repo.is_empty()) {
        // No row is read here: a plain folder counts as the legacy road.
        Some(repo) => wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
            path,
            None,
            std::path::Path::new(repo),
        ),
        None => wefton_foundation::git_repo::GitRepo::wefton_made(),
    }
}

pub(crate) fn git_output_at(
    process: &dyn ProcessPort,
    cwd: &Path,
    repo: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<String, WeftonError> {
    git_output_within(process, cwd, repo, args, deadline().remaining_ms, whose)
}

pub(crate) fn git_dirty(
    process: &dyn ProcessPort,
    cwd: &Path,
    repo: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<bool, WeftonError> {
    let status = git_bytes_within(
        process,
        cwd,
        repo,
        &["status", "--porcelain"],
        deadline().remaining_ms,
        whose,
    )?;
    Ok(!status.trim_ascii().is_empty())
}

pub(crate) fn git_output_within(
    process: &dyn ProcessPort,
    cwd: &Path,
    repo: &Path,
    args: &[&str],
    within_ms: u64,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<String, WeftonError> {
    let bytes = git_bytes_within(process, cwd, repo, args, within_ms, whose)?;
    String::from_utf8(bytes)
        .map_err(|_| cleanup_error(ErrorCode::IoError, "git call failed", "git_failed"))
}

// Git's -z records contain literal filename bytes, including non-UTF-8 names.
pub(crate) fn git_bytes_within(
    process: &dyn ProcessPort,
    cwd: &Path,
    repo: &Path,
    args: &[&str],
    within_ms: u64,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<u8>, WeftonError> {
    let failed = || cleanup_error(ErrorCode::IoError, "git call failed", "git_failed");
    let mut env = BTreeMap::from([("GIT_OPTIONAL_LOCKS".into(), "0".into())]);
    wefton_contracts::child_env::git_message_locale(&mut env);
    let wefton_execution_ports::process::PreparedGit {
        command,
        argv,
        environment,
        controls,
        mut lent,
    } = process
        .git_runner()
        .prepare_git(
            cwd,
            [
                vec!["-C".to_string(), git_repo_text(repo)?],
                args.iter().map(|s| s.to_string()).collect(),
            ]
            .concat(),
            &env,
            whose,
        )
        .map_err(|_| failed())?;
    let outcome = wefton_execution_ports::bounded_run::run_port_completed(
        process,
        &wefton_execution_ports::process::ProcessSpawnRequest {
            controls,
            command,
            argv,
            cwd: cwd.to_path_buf(),
            environment,
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                remaining_ms: within_ms,
                ..deadline()
            },
        },
    )?;
    if outcome.cleanup != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
        return Err(cleanup_error(
            ErrorCode::IoError,
            "git call failed",
            "cleanup_unconfirmed",
        ));
    }
    process.git_runner().finish_prepared_git(&mut lent)?;
    if outcome.timed_out
        || outcome.output_error
        || outcome.wait_failed
        || outcome.stdout_truncated
        || outcome.exit_code != Some(0)
    {
        return Err(failed());
    }
    Ok(outcome.stdout)
}

pub(crate) fn skip_text(reason: &CleanupSkipReason) -> &'static str {
    match reason {
        CleanupSkipReason::NotOwnedByRetiredAgent => "not_owned_by_retired_agent",
        CleanupSkipReason::OutsideDataDir => "outside_data_dir",
        CleanupSkipReason::NotAFolder => "not_a_folder",
        CleanupSkipReason::UnknownContainerState => "unknown_container_state",
        CleanupSkipReason::InUse => "in_use",
        CleanupSkipReason::EngineUnavailable => "podman_unavailable",
        CleanupSkipReason::SharedWithLiveAgent => "shared_with_live_agent",
        CleanupSkipReason::NoProjectRepo => "no_project_repo",
        CleanupSkipReason::ProjectRepo => "project_repo",
        CleanupSkipReason::SharedOutsideDataDir => "shared_outside_data_dir",
        CleanupSkipReason::NotAGitWorktree => "not_a_git_worktree",
        CleanupSkipReason::Dirty => "dirty",
        CleanupSkipReason::UnmergedOrUnpushedCommits => "unmerged_or_unpushed_commits",
        CleanupSkipReason::KeepState => "keep_state",
        CleanupSkipReason::RemoveFailed => "remove_failed",
    }
}

#[cfg(test)]
mod keep_label_tests {
    use super::*;

    fn item(agent_id: Option<&str>, agent_name: Option<&str>) -> LeftoverItem {
        LeftoverItem {
            kind: LeftoverKind::Worktree,
            agent_id: agent_id.map(str::to_string),
            agent_name: agent_name.map(str::to_string),
            project_id: None,
            agent_ids: Vec::new(),
            runtime: None,
            path: None,
            name: None,
            run_scoped: None,
            repo: None,
            dirty: None,
            bytes: None,
        }
    }

    #[test]
    fn kept_ref_label_stays_one_safe_component() {
        assert_eq!(
            keep_agent_label(&item(Some("agent_abc"), Some("Seat 1"))),
            "agent_abc"
        );
        assert_eq!(keep_agent_label(&item(None, Some("Seat 1/x"))), "Seat-1-x");
        assert_eq!(keep_agent_label(&item(None, None)), "agent");
        assert_eq!(keep_agent_label(&item(Some("..."), None)), "agent");
        let long = "a".repeat(100);
        assert_eq!(keep_agent_label(&item(Some(&long), None)).len(), 64);
    }
}
