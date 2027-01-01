use super::spawn_parts::{check_name, model, persist, root_worktree, validate_refs};
use super::{AgentLifecycle, RuntimeChoice, SpawnRequest, SpawnResult};
use crate::agent_registry::{self, AgentRecord, AgentStatus};
use wefton_contracts::proto_vocab::PluginState;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::rbac::{AgentRole, Principal, parse_principal};
use wefton_state_ports::store::project_lock::ProjectLock;

use wefton_contracts::runtime_list::vendor::{
    Vendor, unknown_vendor_sentence, vendor_of_runtime_model,
};
use wefton_feature_ports::launch_judge::{Unknown, advice, as_worked, judged_by_run, plan};
use wefton_feature_ports::models::SpawnModelPolicy;
use wefton_state_ports::store::StoredRecord;

type Result<T> = std::result::Result<T, WeftonError>;

/// The reviewer candidates whose launch is of another maker than the
/// author's work. Each is judged by the model its launch gets: the one
/// written, else the policy's, else the runtime's own default. When
/// there is none, the ones whose maker is known (else all) and why.
fn reviewer_pool(
    ready: &[String],
    author: &StoredRecord,
    project: &str,
    policy: Option<&SpawnModelPolicy>,
    written: Option<&str>,
) -> (Vec<String>, Option<String>) {
    let text = |key: &str| match author.fields.get(key) {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => "",
    };
    let author_runtime = text("runtimePluginId");
    let author_vendor = vendor_of_runtime_model(author_runtime, text("modelId"));
    let launch = |id: &str| plan(policy, id, "reviewer", written, None, None);
    let offered: Vec<&String> = ready
        .iter()
        .filter(|id| policy.is_none_or(|policy| launch(id).offered(policy)))
        .collect();
    let other: Vec<String> = offered
        .iter()
        .filter(|id| Vendor::differs(&author_vendor, &launch(id).vendor()))
        .map(|id| (*id).clone())
        .collect();
    if !other.is_empty() {
        return (other, None);
    }
    let known: Vec<String> = offered
        .iter()
        .filter(|id| !launch(id).vendor().is_unknown())
        .map(|id| (*id).clone())
        .collect();
    let mut notes: Vec<(String, String)> = Vec::new();
    if author_vendor.is_unknown() {
        let model = text("modelId");
        notes.push(advice(
            &Unknown {
                author: true,
                agent: &author.id,
                runtime: author_runtime,
                model: if model.is_empty() { "unset" } else { model },
                set_model: !judged_by_run(author),
            },
            None,
            project,
        ));
    }
    for id in ready.iter().take(4) {
        let launch = launch(id);
        if launch.vendor().is_unknown() {
            let help = format!("--runtime {id} --model <model-id>");
            notes.push(unknown_vendor_sentence(
                &format!("candidate {id}"),
                &format!("候選 {id}"),
                id,
                launch.model.as_deref().unwrap_or("unset"),
                &format!("name it with its model: `{help}`"),
                &format!("請連同模型指定：`{help}`"),
            ));
        }
    }
    if notes.is_empty() {
        notes.push((
            "no runtime of another vendor than the author's; the reviewer shares it".into(),
            "沒有其他廠商的執行環境可用，審查者與作者同廠商".into(),
        ));
    }
    let (en, zh): (Vec<_>, Vec<_>) = notes.into_iter().unzip();
    let note = format!("{} / {}", en.join("; "), zh.join("；"));
    (
        if known.is_empty() {
            ready.to_vec()
        } else {
            known
        },
        Some(note),
    )
}

/// The author's record with the model its work was done with.
fn work_of(
    lifecycle: &AgentLifecycle,
    project: &str,
    author: &str,
) -> Result<Option<StoredRecord>> {
    let store = lifecycle._state.project_store(project)?;
    match store.get("agents", author)? {
        Some(row) => Ok(Some(as_worked(store, row, None)?)),
        None => Ok(None),
    }
}

pub(super) fn error(code: ErrorCode, reason: &str, message: impl Into<String>) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn uses_api_route(id: &str, manifest: &JsonValue) -> bool {
    id.starts_with("api.")
        || matches!(manifest,
        JsonValue::Object(root) if matches!(root.get("metadata"), Some(JsonValue::Object(metadata))
            if matches!(metadata.get("api_route"), Some(JsonValue::Bool(true)))
                || matches!(metadata.get("id"), Some(JsonValue::String(value)) if value.starts_with("api."))))
}

pub(super) fn choose_runtime(
    lifecycle: &AgentLifecycle,
    project: &str,
    role: AgentRole,
    worktree_of: Option<&str>,
) -> Result<RuntimeChoice> {
    choose_runtime_for(lifecycle, project, role, worktree_of, None)
}

fn choose_runtime_for(
    lifecycle: &AgentLifecycle,
    project: &str,
    role: AgentRole,
    worktree_of: Option<&str>,
    written: Option<&str>,
) -> Result<RuntimeChoice> {
    let agents = agent_registry::spawn_candidates(&lifecycle._registry, project)?;
    let mut ready: Vec<String> = lifecycle._plugins.manifest_inventory()?.into_iter()
        .filter(|entry| entry.state == PluginState::Ready && !uses_api_route(&entry.id, &entry.manifest))
        .filter(|entry| matches!(&entry.manifest, JsonValue::Object(fields) if matches!(fields.get("kind"), Some(JsonValue::String(kind)) if kind == "AgentRuntimePlugin")))
        .map(|entry| entry.id).collect();
    ready.sort();
    if ready.is_empty() {
        return Err(error(
            ErrorCode::PluginNotReady,
            "plugin_not_ready",
            "no runtime tool is ready",
        ));
    }
    let author = worktree_of.and_then(|id| {
        agents
            .iter()
            .find(|a| a.id == id && a.status != AgentStatus::Retired)
    });
    let mut pool = ready.clone();
    let mut why = "fewest subagents in this project".to_owned();
    if role == AgentRole::Reviewer
        && let Some(author) = author
        && let Some(worked) = work_of(lifecycle, project, &author.id)?
    {
        let policy = lifecycle._models.spawn_model_policy().ok();
        let (other, note) = reviewer_pool(&ready, &worked, project, policy.as_ref(), written);
        pool = other;
        why = match note {
            Some(note) => format!("{why}; {note}"),
            None => format!(
                "a different vendor from the author ({}), then fewest subagents",
                author.runtime_plugin_id
            ),
        };
    }
    pool.sort_by_key(|id| {
        (
            agents
                .iter()
                .filter(|a| a.status != AgentStatus::Retired && a.runtime_plugin_id == *id)
                .count(),
            id.clone(),
        )
    });
    let id = pool[0].clone();
    Ok(RuntimeChoice {
        note: format!(
            "runtime chosen automatically: {id} ({why}; ready tools: {})",
            ready.join(", ")
        ),
        id,
    })
}

/// Seat-name equality at spawn, the same as the roster resolver's:
/// Unicode lowercase, so names differing only by non-ASCII case are the
/// same name here too instead of two seats one lookup cannot tell apart.
fn same_seat_name(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

fn resolve_agent(agents: &[AgentRecord], reference: &str) -> Result<String> {
    if let Some(agent) = agents.iter().find(|agent| agent.id == reference) {
        return Ok(agent.id.clone());
    }
    let matches: Vec<_> = agents
        .iter()
        .filter(|agent| {
            agent
                .name
                .as_deref()
                .is_some_and(|name| same_seat_name(name, reference))
        })
        .collect();
    if matches.len() > 1 {
        return Err(error(
            ErrorCode::InvalidInput,
            "name_ambiguous",
            "agent name is ambiguous",
        ));
    }
    Ok(matches
        .first()
        .map_or_else(|| reference.to_owned(), |agent| agent.id.clone()))
}

/// Attempts to acquire the project lock for a spawn, retrying when the wait
/// times out while another holder is making progress. A retryable
/// `lock_timeout` means the holder still owns the lock, not that the spawn is
/// rejected, so surfacing the first timeout would fail a spawn that would
/// converge on retry. Only retryable lock waits are retried, and only up to
/// `SPAWN_LOCK_ATTEMPTS` attempts with backoff between them; any other error
/// (including non-retryable lock failures such as `lock_reentrant`) is
/// returned unchanged.
const SPAWN_LOCK_ATTEMPTS: u32 = 4;

fn retryable_lock_timeout(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_timeout")
        && matches!(error.details.get("retryable"), Some(JsonValue::Bool(true)))
}

fn acquire_spawn_lock(lifecycle: &AgentLifecycle, project_id: &str) -> Result<ProjectLock> {
    let tick = lifecycle._clock.elapsed_origin();
    let start = tick();
    let budget = std::time::Duration::from_secs(60);
    let mut wait_ms: u64 = 50;
    let mut attempt = 0_u32;
    loop {
        match ProjectLock::acquire(lifecycle._state.store(), project_id) {
            Ok(lock) => return Ok(lock),
            Err(error) if retryable_lock_timeout(&error) && attempt + 1 < SPAWN_LOCK_ATTEMPTS => {
                attempt += 1;
                let remaining = budget.saturating_sub(tick().saturating_sub(start));
                if remaining.is_zero() {
                    return Err(error);
                }
                let step_ms = remaining.as_millis().min(u128::from(wait_ms)) as u64;
                std::thread::sleep(if step_ms > 0 {
                    std::time::Duration::from_millis(step_ms)
                } else {
                    remaining
                });
                wait_ms = wait_ms.saturating_mul(2).min(500);
            }
            Err(error) => return Err(error),
        }
    }
}

fn spawn_leader(
    lifecycle: &AgentLifecycle,
    project: &str,
    agents: &[AgentRecord],
) -> Result<Option<String>> {
    let leases = crate::lease_store::lease_store(
        lifecycle._state.clone(),
        std::time::Duration::from_secs(60),
    )?;
    Ok(
        crate::lease_store::live_leader(&leases, project, lifecycle._clock.now())?
            .map(|lease| lease.leader_id)
            .or_else(|| {
                agents
                    .iter()
                    .find(|agent| {
                        agent.role == AgentRole::Leader && agent.status != AgentStatus::Retired
                    })
                    .map(|agent| agent.id.clone())
            }),
    )
}

fn verify_copied_worker(
    lifecycle: &AgentLifecycle,
    request: &SpawnRequest,
    project: &wefton_feature_ports::projects::ProjectRecord,
    record: &wefton_feature_ports::projects::WorktreeRecord,
    leader: Option<&str>,
) -> Result<Vec<AgentRecord>> {
    let agents = agent_registry::spawn_candidates(&lifecycle._registry, &request.project_id)?;
    if agents.iter().any(|agent| {
        agent.status != AgentStatus::Retired
            && agent.worktree.as_deref() == Some(record.path.as_str())
    }) {
        return Err(error(
            ErrorCode::Conflict,
            "worktree_in_use",
            "worktree is already used by an agent",
        ));
    }
    let scope = lifecycle._projects.get_project(&request.project_id);
    let valid = scope.as_ref().is_ok_and(|current| current == project)
        && spawn_leader(lifecycle, &request.project_id, &agents)?.as_deref() == leader
        && !agents.iter().any(|agent| {
            matches!((&request.name, &agent.name), (Some(requested), Some(existing))
                if same_seat_name(requested, existing))
        });
    if !valid {
        if record.created {
            lifecycle._projects.undo_writer_worktree(record)?;
        }
        return Err(error(
            ErrorCode::Conflict,
            "worker_copy_scope_changed",
            "The project, leader or seat name changed during the copy. Retry the spawn / 複製期間專案、負責人或席位名稱已變更，請重試",
        ));
    }
    Ok(agents)
}

#[rustfmt::skip]
pub(super) fn spawn(
    lifecycle: &AgentLifecycle,
    request: &SpawnRequest,
    request_id: Option<&str>,
    batch: bool,
) -> Result<(SpawnResult, bool)> {
    if matches!(request.role, AgentRole::Researcher | AgentRole::Dispatcher)
        && (request.worktree.is_some() || request.worktree_of.is_some())
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "role_has_no_workspace",
            "this role has no workspace",
        ));
    }
    if request.worktree.is_some() && request.worktree_of.is_some() {
        return Err(error(
            ErrorCode::InvalidInput,
            "worktree_options_conflict",
            "worktree and worktree-of cannot be used together",
        ));
    }
    check_name(request.name.as_deref())?;
    for (value, max, reason) in [
        (request.model.as_deref(), 200, "model_not_in_catalog"),
        (request.effort.as_deref(), 200, "effort_not_in_model"),
        (request.worktree.as_deref(), 1024, "worktree_path_invalid"),
    ] {
        if value.is_some_and(|text| text.trim().is_empty() || text.len() > max) {
            return Err(error(
                ErrorCode::InvalidInput,
                reason,
                "invalid spawn value",
            ));
        }
    }

    if request
        .name
        .as_deref()
        .is_some_and(|n| n == "." || n == "..")
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "name_invalid",
            "agent name must name a directory",
        ));
    }
    let project = lifecycle._projects.get_project(&request.project_id)?;
    let mut lock = acquire_spawn_lock(lifecycle, &request.project_id)?;
    let agents = agent_registry::spawn_candidates(&lifecycle._registry, &request.project_id)?;
    if let Some(request_id) = request_id {
        let id = format!(
            "spawn-{}-{}-{request_id}",
            request.project_id.len(),
            request.project_id
        );
        if let Some(row) = lifecycle
            ._state
            .project_store(&request.project_id)?
            .get("spawn-claims", &id)?
        {
            let field = |key: &str| match row.fields.get(key) {
                Some(JsonValue::String(value)) => Some(value.as_str()),
                _ => None,
            };
            if field("binding") != Some("spawn-atomic-v1") {
                return Err(error(
                    ErrorCode::Conflict,
                    "spawn_claim_unverified",
                    "existing spawn claim cannot be verified",
                ));
            }
            if field("actor") != Some(request.actor.as_str()) {
                return Err(error(
                    ErrorCode::Conflict,
                    "spawn_claim_actor",
                    "request belongs to another actor",
                ));
            }
            let agent = agents
                .iter()
                .find(|a| Some(a.id.as_str()) == field("agentId"))
                .ok_or_else(|| {
                    error(
                        ErrorCode::Conflict,
                        "spawn_claim_missing",
                        "claimed agent is unavailable",
                    )
                })?;
            if agent.status == AgentStatus::Retired
                || agent.role != request.role
                || agent.name != request.name
                || row.fields.get("requestedConfiguration").is_some_and(|saved| {
                    *saved != super::spawn_parts::requested_configuration(request)
                })
            {
                return Err(error(
                    ErrorCode::Conflict,
                    "spawn_claim_mismatch",
                    "request belongs to a different spawn",
                ));
            }
            return Ok((
                SpawnResult {
                    agent: agent.clone(),
                    note: None,
                    warnings: Vec::new(),
                    worktree: None,
                },
                true,
            ));
        }
    }
    let actor_id = match parse_principal(&request.actor) {
        Principal::Human(_) => None,
        Principal::Agent(id) => {
            // One word for one thing: the guide's seat name counts as the
            // actor, resolved to the id through the same roster lookup the
            // parent and worktree references use.
            let id = resolve_agent(&agents, &id).map_err(|_| {
                error(
                    ErrorCode::Forbidden,
                    "agent_spawn_forbidden",
                    "actor is not in the project",
                )
            })?;
            let actor = agents.iter().find(|a| a.id == id).ok_or_else(|| {
                error(
                    ErrorCode::Forbidden,
                    "agent_spawn_forbidden",
                    "actor is not in the project",
                )
            })?;
            if actor.status == AgentStatus::Retired {
                return Err(error(
                    ErrorCode::Forbidden,
                    "agent_retired",
                    "retired agents cannot spawn",
                ));
            }
            if actor.role != AgentRole::Leader {
                return Err(error(
                    ErrorCode::Forbidden,
                    "agent_spawn_forbidden",
                    "only the leader may spawn",
                ));
            }
            Some(id)
        }
        Principal::Invalid => {
            return Err(error(
                ErrorCode::Forbidden,
                "agent_spawn_forbidden",
                "invalid actor",
            ));
        }
    };
    let existing = request.name.as_ref().and_then(|name| agents.iter().find(|agent| agent.name.as_deref().is_some_and(|value| same_seat_name(value, name))));
    if !batch && let Some(agent) = existing {
        return Err(error(ErrorCode::Conflict, "name_in_use", format!("the name {} is already used in this project", agent.name.as_deref().unwrap_or_default())));
    }
    if request.role == AgentRole::Leader && request.parent.is_some() {
        return Err(error(
            ErrorCode::Forbidden,
            "leader_parent_invalid",
            "leader cannot have a parent",
        ));
    }
    let leader = spawn_leader(lifecycle, &request.project_id, &agents)?;
    if actor_id
        .as_ref()
        .is_some_and(|actor| Some(actor) != leader.as_ref())
    {
        return Err(error(
            ErrorCode::Forbidden,
            "not_current_leader",
            "actor is not the current leader",
        ));
    }
    if request.role == AgentRole::Leader && leader.is_some() && existing.is_none() {
        return Err(error(
            ErrorCode::Forbidden,
            "leader_exists",
            "project already has a leader",
        ));
    }
    let parent = if request.role == AgentRole::Leader {
        None
    } else if let Some(reference) = request.parent.as_deref() {
        let id = resolve_agent(&agents, reference)?;
        let parent = agents.iter().find(|agent| agent.id == id).ok_or_else(|| {
            error(
                ErrorCode::NotFound,
                "parent_not_found",
                "parent agent not found",
            )
        })?;
        if parent.status == AgentStatus::Retired {
            return Err(error(
                ErrorCode::Forbidden,
                "parent_retired",
                "parent agent is retired",
            ));
        }
        Some(id)
    } else {
        leader.clone()
    };
    if request.parent.is_some() && parent != leader {
        return Err(error(
            ErrorCode::Forbidden,
            "parent_not_leader",
            "parent must be the current leader",
        ));
    }
    let source = if let Some(reference) = request.worktree_of.as_deref() {
        if request.role != AgentRole::Reviewer {
            return Err(error(
                ErrorCode::InvalidInput,
                "worktree_of_requires_read_only",
                "worktree-of requires reviewer role",
            ));
        }
        let id = resolve_agent(&agents, reference)?;
        let source = agents.iter().find(|a| a.id == id).ok_or_else(|| {
            error(
                ErrorCode::NotFound,
                "ref_target_not_found",
                "worktree source not found",
            )
        })?;
        if source.worktree.is_none() {
            return Err(error(
                ErrorCode::InvalidInput,
                "worktree_of_has_no_worktree",
                "worktree source has no worktree",
            ));
        }
        Some(source)
    } else {
        None
    };

    let needs_mount = request.worktree.is_some() || source.is_some();
    if needs_mount
        && matches!(&project.policy, JsonValue::Object(policy) if policy.get("sandbox").is_some_and(|value| !matches!(value, JsonValue::Null)))
    {
        return Err(error(
            ErrorCode::Unsupported,
            "mount_outside_approved",
            "sandbox worktree approval is unavailable",
        ));
    }
    let mut worktree = source
        .and_then(|a| a.worktree.clone())
        .or_else(|| request.worktree.clone());
    validate_refs(&request.refs, &agents, worktree.as_deref())?;
    let mut warnings = Vec::new();
    let (runtime, model_id, effort, options, note) = if request.role == AgentRole::Leader {
        // The leader is the person's own agent (or the person at the keyboard):
        // wefton starts no program for its seat, so no runtime is needed and
        // none may be refused for it. Use "none" when unset so readers that
        // require a non-empty runtimePluginId stay consistent.
        let runtime = match &request.runtime {
            Some(runtime) => wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime),
            None => match existing.filter(|_| batch) {
                Some(existing) => existing.runtime_plugin_id.clone(),
                None => "none".to_owned(),
            },
        };
        (
            runtime,
            request.model.clone(),
            request.effort.clone(),
            None,
            None,
        )
    } else {
        let (runtime, note) = match &request.runtime {
            Some(runtime) => {
                let inventory = lifecycle._plugins.manifest_inventory()?;
                if !inventory
                    .iter()
                    .any(|entry| entry.id == *runtime && entry.state == PluginState::Ready)
                {
                    return Err(error(
                        ErrorCode::PluginNotReady,
                        "plugin_not_ready",
                        format!("runtime plugin {runtime} is not READY"),
                    ));
                }
                // A written runtime is taken; it is said when it is not
                // shown to be of another maker than the author's work.
                let mut note = None;
                if request.role == AgentRole::Reviewer
                    && let Some(author) = source
                    && let Some(worked) = work_of(lifecycle, &request.project_id, &author.id)?
                {
                    let policy = lifecycle._models.spawn_model_policy().ok();
                    note = reviewer_pool(
                        std::slice::from_ref(runtime),
                        &worked,
                        &request.project_id,
                        policy.as_ref(),
                        request.model.as_deref(),
                    )
                    .1;
                }
                (runtime.clone(), note)
            }
            None => {
                if let Some(existing) = existing.filter(|_| batch) {
                    (existing.runtime_plugin_id.clone(), None)
                } else {
                    let choice = choose_runtime_for(
                        lifecycle,
                        &request.project_id,
                        request.role.clone(),
                        source.map(|a| a.id.as_str()),
                        request.model.as_deref(),
                    )?;
                    (choice.id, Some(choice.note))
                }
            }
        };
        let inventory = lifecycle._plugins.manifest_inventory()?;
        let manifest = inventory
            .iter()
            .find(|entry| entry.id == runtime && entry.state == PluginState::Ready)
            .ok_or_else(|| {
                error(
                    ErrorCode::PluginNotReady,
                    "plugin_not_ready",
                    "runtime plugin is unavailable",
                )
            })?;
        if uses_api_route(&runtime, &manifest.manifest) {
            return Err(error(
                ErrorCode::Forbidden,
                "api_route_not_configured",
                "API route configuration cannot be verified",
            ));
        }
        let options =
            super::spawn_parts::options(lifecycle, &runtime, &manifest.manifest, &request.options)?;
        // A reviewer is started with the model it was judged by, the
        // policy's too; the seat records that it was not asked for.
        let launch_model = if request.role == AgentRole::Reviewer {
            let seat = existing
                .filter(|a| a.model_selection.model == agent_registry::ModelSelectionSource::Cell)
                .and_then(|a| a.model_id.as_deref());
            let policy = lifecycle._models.spawn_model_policy()?;
            plan(
                Some(&policy),
                &runtime,
                "reviewer",
                request.model.as_deref(),
                seat,
                None,
            )
            .model
        } else {
            request.model.clone()
        };
        let checked = model(
            lifecycle,
            &runtime,
            &request.role,
            launch_model.as_deref(),
            request.effort.as_deref(),
            // A repair command names a seat that exists, never the name
            // of one that is still to be made.
            existing.map(|agent| agent.id.as_str()),
        )?;
        warnings.extend(checked.not_checked);
        (runtime, checked.model, checked.effort, options, note)
    };
    if let Some(existing) = existing {
        if existing.status == AgentStatus::Retired || existing.role != request.role {
            return Err(error(ErrorCode::Conflict, "batch_config_conflict", "existing agent has different configuration or is retired"));
        }
        if matches!(request.role, AgentRole::Worker) && !request.no_create_worktree && worktree.is_none() {
            worktree = match existing.worktree.as_deref() {
                Some(path) if std::path::Path::new(path).file_name().and_then(|n| n.to_str())
                    .is_some_and(|leaf| wefton_foundation::core_path_key::fresh_worktree_for(leaf, &existing.id)) => Some(path.into()),
                _ => Some(root_worktree(lifecycle, &request.project_id, request.name.as_deref().unwrap_or_default())?),
            };
        }
        if existing.status != AgentStatus::Retired
            && existing.role == request.role && existing.runtime_plugin_id == runtime
            && existing.model_id == model_id && existing.effort == effort
            && existing.parent_agent_id == parent && existing.worktree == worktree
            && existing.worktree_of == source.map(|agent| agent.id.clone())
            && existing.purpose == request.purpose && existing.refs == request.refs
            && existing.options == options {
            return Ok((SpawnResult { agent: existing.clone(), note: None, warnings, worktree: None }, true));
        }
        return Err(error(ErrorCode::Conflict, "batch_config_conflict", "existing agent has different configuration or is retired"));
    }
    let id =
        wefton_foundation::core_ids::opaque_id_text(&wefton_foundation::core_ids::new_id("agent")?)
            .to_owned();
    let mut made = None;
    let mut refreshed_agents = None;
    let _copy_lock;
    if matches!(request.role, AgentRole::Worker) && !request.no_create_worktree {
        if worktree.is_none() {
            let name = request.name.as_deref().unwrap_or(&id);
            worktree = Some(root_worktree(lifecycle, &request.project_id, name)?);
        }
        if let Some(path) = &worktree
            && agents.iter().any(|a| {
                matches!(a.role, AgentRole::Worker)
                    && a.status != AgentStatus::Retired
                    && a.worktree.as_deref() == Some(path)
            })
        {
            return Err(error(
                ErrorCode::Conflict,
                "worktree_in_use",
                "worktree is already used by a writer",
            ));
        }
        let path = worktree.as_deref().unwrap_or_default();
        _copy_lock = lifecycle._projects.lock_worker_worktree(path)?;
        let allocate = || lifecycle._projects.allocate_worker_worktree(
            &request.project_id, path, request.name.as_deref(),
        );
        let record = if lifecycle.background_worker_copy {
            lock.release()?;
            let record = allocate()?;
            // The workspace lock stays held across revalidation and commit.
            lock = acquire_spawn_lock(lifecycle, &request.project_id)?;
            refreshed_agents = Some(verify_copied_worker(
                lifecycle, request, &project, &record, leader.as_deref(),
            )?);
            record
        } else {
            allocate()?
        };
        worktree = Some(record.path.clone());
        made = Some(record);
    }
    if let Some(path) = worktree.as_deref() {
        let latest = refreshed_agents.as_deref().unwrap_or(&agents);
        let check = super::spawn_parts::check_worktree(lifecycle, latest, &request.role, path)
            .and_then(|()| validate_refs(&request.refs, latest, Some(path)));
        if let Err(cause) = check {
            if let Some(record) = &made
                && record.created
            {
                lifecycle._projects.undo_writer_worktree(record)?;
            }
            return Err(cause);
        }
    }
    let agent = AgentRecord {
        id: id.clone(),
        project_id: request.project_id.clone(),
        name: request.name.clone(),
        role: request.role.clone(),
        runtime_plugin_id: runtime,
        model_id,
        model_selection: agent_registry::ModelSelection {
            model: if request.model.is_some() {
                agent_registry::ModelSelectionSource::Explicit
            } else {
                agent_registry::ModelSelectionSource::Cell
            },
            effort: if request.effort.is_some() {
                agent_registry::ModelSelectionSource::Explicit
            } else {
                agent_registry::ModelSelectionSource::Cell
            },
        },
        effort,
        parent_agent_id: parent,
        spawned_by_agent_id: actor_id,
        permissions: vec![],
        worktree,
        worktree_of: source.map(|a| a.id.clone()),
        purpose: request
            .purpose
            .as_ref()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty()),
        options,
        refs: request.refs.clone(),
        status: AgentStatus::Idle,
        created_at: crate::runner_svc::iso_from_time(lifecycle._clock.now())
            .and_then(|value| crate::agent_registry::parse_iso_time(&value))
            .ok_or_else(|| error(ErrorCode::InvalidInput, "clock_invalid", "invalid clock"))?,
        current_turn: None,
        retired_at: None,
        retired_by: None,
    };
    if let Err(cause) = persist(lifecycle, request, &agent, request_id, made.as_ref().and_then(|worktree| worktree.base()), made.as_ref().and_then(|worktree| worktree.branch.as_deref())) {
        if let Some(record) = &made
            && record.created
        {
            match lifecycle
                ._state
                .project_store(&request.project_id)?
                .get("agents", &id)
            {
                Ok(None) => {
                    lifecycle._projects.undo_writer_worktree(record)?;
                }
                Ok(Some(_)) | Err(_) => {
                    return Err(error(
                        ErrorCode::IoError,
                        "spawn_commit_unconfirmed",
                        "agent commit outcome is unconfirmed; worktree retained",
                    ));
                }
            }
        }
        return Err(cause);
    }
    if let Some(record) = &made
        && record.created
    {
        // A journal left after the commit cannot invalidate a ready seat.
        // Its agent row protects the publication from a later retry.
        let _ = lifecycle._projects.finish_worker_worktree(record);
    }
    let _ = lock.release();
    Ok((
        SpawnResult {
            agent,
            note,
            warnings,
            worktree: made,
        },
        false,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat(id: &str, name: &str) -> AgentRecord {
        AgentRecord {
            id: id.into(),
            project_id: "project_demo".into(),
            name: Some(name.into()),
            role: AgentRole::Worker,
            runtime_plugin_id: "test.rt".into(),
            model_id: None,
            model_selection: agent_registry::ModelSelection {
                model: agent_registry::ModelSelectionSource::Cell,
                effort: agent_registry::ModelSelectionSource::Cell,
            },
            effort: None,
            parent_agent_id: None,
            spawned_by_agent_id: None,
            permissions: Vec::new(),
            worktree: None,
            worktree_of: None,
            purpose: None,
            options: None,
            refs: Vec::new(),
            status: AgentStatus::Idle,
            created_at: std::time::UNIX_EPOCH,
            current_turn: None,
            retired_at: None,
            retired_by: None,
        }
    }

    #[test]
    fn seat_names_fold_unicode_case_like_the_roster() {
        assert!(same_seat_name("lead", "LEAD"));
        // ẞ (U+1E9E) lowercases to ß: the same seat, not two seats one
        // lookup cannot tell apart.
        assert!(same_seat_name("maße", "MAẞE"));
        assert!(!same_seat_name("lead", "w1"));
        assert!(!same_seat_name("maße", "masse"));
    }

    #[test]
    fn spawn_resolution_sees_the_non_ascii_twin() {
        let agents = vec![seat("agent_a", "maße")];
        assert_eq!(resolve_agent(&agents, "MAẞE").unwrap(), "agent_a");
        assert_eq!(resolve_agent(&agents, "agent_a").unwrap(), "agent_a");
    }
}
