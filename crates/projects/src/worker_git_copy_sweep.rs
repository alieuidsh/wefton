use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::GitRunPort;
use wefton_feature_ports::agents::AgentLockRequest;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::audit::sanitize_audit_event;

use crate::project_store::ProjectStore;
use crate::worker_git_copy::SweepCandidate;
use crate::worker_git_copy::SweepRemoval;
use crate::worker_git_copy::SweepTree;
use crate::worker_git_copy::copy_shared_peers;

pub const KEEP_AGENT_LIVE: &str = "agent_live";
pub const KEEP_REGISTRY_UNAVAILABLE: &str = "registry_unavailable";
pub const KEEP_LOCK_HELD: &str = "lock_held";
pub const KEEP_OPEN_TASK: &str = "open_task";
pub const KEEP_SHARED_WORKTREE: &str = "shared_worktree";
pub const KEEP_PEERS_UNAVAILABLE: &str = "peers_unavailable";
pub const KEEP_TASKS_UNAVAILABLE: &str = "tasks_unavailable";
pub const KEEP_DIRTY: &str = "dirty";
pub const KEEP_UNPUSHED: &str = "unpushed";
pub const KEEP_GIT_UNAVAILABLE: &str = "git_unavailable";
pub const KEEP_IDENTITY_MISMATCH: &str = "identity_mismatch";
pub const KEEP_REMOVE_FAILED: &str = "remove_failed";
pub const KEEP_STAT_UNAVAILABLE: &str = "stat_unavailable";
pub const KEEP_DRY_RUN: &str = "dry_run";
pub const KEEP_ALREADY_RELEASED: &str = "already_released";

const TERMINAL_TASK_STATES: &[&str] = &["DONE", "FAILED", "CANCELLED"];

const SWEEP_LOCK_KIND: &str = "cleanup";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepRequest {
    pub actor: String,
    pub project_id: Option<String>,
    pub dry_run: bool,
    pub max_copies: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweptCopy {
    pub authority_ref: String,
    pub agent_id: String,
    pub project_id: String,
    pub path: String,
    pub record_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptCopy {
    pub authority_ref: String,
    pub agent_id: String,
    pub project_id: String,
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepResult {
    pub removed: Vec<SweptCopy>,
    pub kept: Vec<KeptCopy>,
    pub truncated: bool,
}

fn fail(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn invalid_request(message: &str, reason: &str) -> WeftonError {
    fail(ErrorCode::InvalidInput, message, reason)
}

fn git_failed() -> WeftonError {
    fail(
        ErrorCode::IoError,
        "worker Git copy sweep cannot read the copy / worker Git 複本清理無法讀取複本",
        "git_unavailable",
    )
}

enum AgentState {
    Retired,
    Gone,
    Live,
}

fn agent_state(agents: &dyn AgentService, agent_id: &str) -> Result<AgentState, WeftonError> {
    match agents.get_agent(agent_id) {
        Ok(JsonValue::Object(row)) => {
            if row.get("status") == Some(&JsonValue::String("RETIRED".into())) {
                Ok(AgentState::Retired)
            } else {
                Ok(AgentState::Live)
            }
        }
        Ok(_) => Ok(AgentState::Live),
        Err(error) if error.code == ErrorCode::NotFound => Ok(AgentState::Gone),
        Err(error) => Err(error),
    }
}

fn peer_ids(
    agents: &dyn AgentService,
    owner: &str,
    project: &str,
    copy_path: &str,
) -> Result<Vec<String>, WeftonError> {
    if let Ok(peers) = copy_shared_peers(agents, owner, project) {
        let mut peers = peers;
        peers.sort();
        peers.dedup();
        return Ok(peers);
    }
    let mut peers = Vec::new();
    for row in agents.list_agent_rows(project, None, None, true)? {
        let JsonValue::Object(row) = row else {
            continue;
        };
        let id = match row.get("id") {
            Some(JsonValue::String(id)) => id.clone(),
            _ => continue,
        };
        if id != owner && row.get("worktree") == Some(&JsonValue::String(copy_path.into())) {
            peers.push(id);
        }
    }
    peers.sort();
    peers.dedup();
    Ok(peers)
}

fn has_open_task(rows: &[JsonValue], agents: &HashSet<String>) -> bool {
    rows.iter().any(|row| {
        let JsonValue::Object(row) = row else {
            return false;
        };
        let assigned = matches!(&row.get("assignee"), Some(JsonValue::String(a)) if agents.contains(a));

        let open = !matches!(&row.get("state"), Some(JsonValue::String(s)) if TERMINAL_TASK_STATES.contains(&s.as_str()));
        assigned && open
    })
}

pub(crate) fn git_in(
    git: &dyn GitRunPort,
    env: &ChildEnvironment,
    cwd: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<u8>, WeftonError> {
    let prefixed = ["--git-dir=.git", "--work-tree=."]
        .into_iter()
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let output = git.run_git(cwd, &prefixed, env, None, whose)?;
    if output.exit_code != 0 {
        return Err(git_failed());
    }
    Ok(output.stdout)
}

struct HeldLocks(Vec<Box<dyn wefton_feature_ports::agents::AgentLockHandle>>);

impl Drop for HeldLocks {
    fn drop(&mut self) {
        for handle in self.0.drain(..) {
            let _ = handle.release();
        }
    }
}

enum CopyOutcome {
    Removed(SweptCopy),
    Kept(String),
}

fn audit_removal(store: &ProjectStore, actor: &str, copy: &SweptCopy) -> Result<(), WeftonError> {
    let data = JsonValue::Object(BTreeMap::from([
        ("agentId".into(), JsonValue::String(copy.agent_id.clone())),
        (
            "authorityRef".into(),
            JsonValue::String(copy.authority_ref.clone()),
        ),
        (
            "projectId".into(),
            JsonValue::String(copy.project_id.clone()),
        ),
        ("path".into(), JsonValue::String(copy.path.clone())),
        ("kind".into(), JsonValue::String("worker_git_copy".into())),
    ]));
    let scope = JsonValue::String(format!("project:{}", copy.project_id));
    let event = sanitize_audit_event(
        actor,
        "worker_git_copy.sweep_removed",
        &scope,
        &JsonValue::Null,
        &data,
        &held_value_registry(),
    )?;
    let _ = store._state.audit().append(&event, &mut |_: u64| {})?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
// gitrepo-reviewed: sweep_one
fn sweep_one(
    store: &ProjectStore,
    messages: &dyn MessageService,
    env: &ChildEnvironment,
    request: &SweepRequest,
    candidate: &SweepCandidate,
    tasks_cache: &mut HashMap<String, Vec<JsonValue>>,
) -> Result<CopyOutcome, String> {
    let path = candidate.root.join(&candidate.leaf);
    let path_text = path.to_string_lossy().into_owned();
    let kept = |reason: &str| CopyOutcome::Kept(reason.into());

    match agent_state(store._agents.as_ref(), &candidate.owner_agent_id)
        .map_err(|_| KEEP_REGISTRY_UNAVAILABLE)?
    {
        AgentState::Live => return Ok(kept(KEEP_AGENT_LIVE)),
        AgentState::Retired | AgentState::Gone => {}
    }

    let _held = if request.dry_run {
        HeldLocks(Vec::new())
    } else {
        let lock_request = AgentLockRequest {
            project_id: candidate.project_id.clone(),
            agent_id: candidate.owner_agent_id.clone(),
            kind: SWEEP_LOCK_KIND.into(),
            pid: 0,
            heartbeat_ms: 1000,
            stale_ms: 5000,
        };
        match store._agents.wait_agent_lock(&lock_request, Duration::ZERO) {
            Ok(handle) if handle.is_held() && !handle.lost() => HeldLocks(vec![handle]),
            Ok(handle) => {
                let _ = handle.release();
                return Ok(kept(KEEP_LOCK_HELD));
            }
            Err(_) => return Ok(kept(KEEP_LOCK_HELD)),
        }
    };

    let peers = peer_ids(
        store._agents.as_ref(),
        &candidate.owner_agent_id,
        &candidate.project_id,
        &path_text,
    )
    .map_err(|_| KEEP_PEERS_UNAVAILABLE)?;
    for peer in &peers {
        match agent_state(store._agents.as_ref(), peer).map_err(|_| KEEP_REGISTRY_UNAVAILABLE)? {
            AgentState::Live => return Ok(kept(KEEP_SHARED_WORKTREE)),
            AgentState::Retired | AgentState::Gone => {}
        }
    }

    let rows = match tasks_cache.get(&candidate.project_id) {
        Some(rows) => rows.clone(),
        None => {
            let rows = messages
                .list_tasks(&candidate.project_id)
                .map_err(|_| KEEP_TASKS_UNAVAILABLE)?;
            tasks_cache.insert(candidate.project_id.clone(), rows.clone());
            rows
        }
    };
    let mut holders = HashSet::from([candidate.owner_agent_id.clone()]);
    holders.extend(peers.iter().cloned());
    if has_open_task(&rows, &holders) {
        return Ok(kept(KEEP_OPEN_TASK));
    }

    let present = store
        .worker_copies
        .sweep_inspect(store._state.filesystem(), candidate)
        .map_err(|_| KEEP_STAT_UNAVAILABLE)?;
    if present == SweepTree::Present {
        // The sweep reads the copy as the project's seat: the record names the
        // project, never the copy itself. Without the record the copy is read
        // on the old no-record road, plain git in the copy's folder.
        let row = store
            ._state
            .store()
            .get("projects", &candidate.project_id)
            .ok()
            .flatten();
        let repo = row
            .as_ref()
            .and_then(|project| match project.fields.get("repo") {
                Some(JsonValue::String(repo)) if Path::new(repo).is_absolute() => {
                    Some(PathBuf::from(repo))
                }
                _ => None,
            });
        let verified = row.as_ref().and_then(|project| {
            wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project.fields)
        });
        let whose = match repo {
            Some(repo) => {
                wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(&path, verified, &repo)
            }
            None => wefton_foundation::git_repo::GitRepo::wefton_made(),
        };
        crate::worker_git_copy_sweep_git::clean(
            store._sync_inputs.3.as_ref(),
            env,
            &path,
            &candidate.expected_head,
            &whose,
        )?;
    }

    if request.dry_run {
        return Ok(kept(KEEP_DRY_RUN));
    }

    let removed = SweptCopy {
        authority_ref: candidate.key.clone(),
        agent_id: candidate.owner_agent_id.clone(),
        project_id: candidate.project_id.clone(),
        path: path_text,
        record_only: false,
    };
    match store
        .worker_copies
        .sweep_remove(store._state.filesystem(), candidate)
    {
        Ok(SweepRemoval::RemovedTree) => Ok(CopyOutcome::Removed(removed)),
        Ok(SweepRemoval::RecordOnly) => Ok(CopyOutcome::Removed(SweptCopy {
            record_only: true,
            ..removed
        })),
        Ok(SweepRemoval::AlreadyGone) => Ok(kept(KEEP_ALREADY_RELEASED)),
        Err(error) if error.code == ErrorCode::Forbidden => Ok(kept(KEEP_IDENTITY_MISMATCH)),
        Err(_) => Ok(kept(KEEP_REMOVE_FAILED)),
    }
}

pub fn sweep_worker_git_copies(
    store: &ProjectStore,
    messages: &dyn MessageService,
    env: &ChildEnvironment,
    request: &SweepRequest,
) -> Result<SweepResult, WeftonError> {
    if request.actor.trim().is_empty() {
        return Err(invalid_request(
            "sweep actor is required / 需要指定清理執行者",
            "sweep_actor_required",
        ));
    }
    if request.max_copies == 0 {
        return Err(invalid_request(
            "sweep max_copies must be positive / 清理上限必須為正數",
            "sweep_max_copies_required",
        ));
    }
    let mut candidates = store.worker_copies.sweep_candidates()?;
    if let Some(project) = request.project_id.as_deref() {
        candidates.retain(|candidate| candidate.project_id == project);
    }
    let truncated = candidates.len() > request.max_copies;
    candidates.truncate(request.max_copies);
    let mut result = SweepResult {
        removed: Vec::new(),
        kept: Vec::new(),
        truncated,
    };
    let mut tasks_cache: HashMap<String, Vec<JsonValue>> = HashMap::new();
    for candidate in &candidates {
        let path = candidate
            .root
            .join(&candidate.leaf)
            .to_string_lossy()
            .into_owned();
        let kept = |reason: String| KeptCopy {
            authority_ref: candidate.key.clone(),
            agent_id: candidate.owner_agent_id.clone(),
            project_id: candidate.project_id.clone(),
            path: path.clone(),
            reason,
        };
        let outcome = match sweep_one(store, messages, env, request, candidate, &mut tasks_cache) {
            Ok(CopyOutcome::Removed(copy)) => {
                audit_removal(store, &request.actor, &copy)?;
                result.removed.push(copy);
                continue;
            }
            Ok(CopyOutcome::Kept(reason)) => kept(reason),
            Err(reason) => kept(reason),
        };
        result.kept.push(outcome);
    }
    Ok(result)
}
