use super::*;

struct FirstRunProbe {
    _state: wefton_state_ports::compose::StateInputs,
    _reader: std::sync::Weak<dyn wefton_execution_ports::transport::RuntimeProbeInputPort>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _probe: std::sync::Arc<dyn wefton_execution_ports::process::LocalProbePort>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _transports: Vec<std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>>,
    _services: std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
}

impl crate::runtime_caps::ModeProbe for FirstRunProbe {
    fn probe_mode(
        &self,
        _context: &crate::runtime_caps::ProbeContext,
        _mode: crate::runtime_caps::ProbeMode,
        _deadline: std::time::Duration,
    ) -> Result<crate::runtime_caps::ModeRecord, wefton_foundation::core_error::WeftonError> {
        Err(resolve_parts::service_unavailable())
    }

    fn folders(
        &self,
        _context: &crate::runtime_caps::ProbeContext,
    ) -> Result<Vec<crate::runtime_caps::FolderRef>, wefton_foundation::core_error::WeftonError>
    {
        Err(resolve_parts::service_unavailable())
    }
}

pub(super) fn bind_probe(
    registry: &mut AgentRegistry,
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) {
    registry._probe_inputs = Some(execution.runtime_probe_inputs.clone());
    registry._probe = Some(execution.probe.clone());
    registry._mode_probe = Some(std::sync::Arc::new(FirstRunProbe {
        _state: state.clone(),
        _reader: std::sync::Arc::downgrade(&execution.runtime_probe_inputs),
        _clock: execution.clock.clone(),
        _process: execution.process.clone(),
        _probe: execution.probe.clone(),
        _backend: execution.backend.clone(),
        _transports: execution.transports.clone(),
        _services: services.clone(),
    }));
}

pub(super) fn roster(
    registry: &AgentRegistry,
    project_id: &str,
) -> Result<
    Vec<wefton_feature_ports::agents::AgentRosterEntry>,
    wefton_foundation::core_error::WeftonError,
> {
    let registry = registry.clone();
    require_project(&registry, project_id)?;
    Ok(project_agents(&registry, project_id)?
        .iter()
        .map(binding_of)
        .collect())
}

pub(super) fn current_leader(
    registry: &AgentRegistry,
    project_id: &str,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    require_project(registry, project_id)?;
    let leases = crate::lease_store::lease_store(
        registry._state.clone(),
        Duration::from_millis(crate::lease_store::default_lease_ttl_ms()),
    )?;
    let Some(view) = crate::lease_store::live_leader(&leases, project_id, registry._clock.now())?
    else {
        return Ok(None);
    };
    // THE place that answers "who is the leader now": a live lease whose
    // holder was retired names nobody. Every leader gate (promote, task
    // create/cancel, usage, renew-by-acting) reads this one answer.
    let retired = registry
        ._state
        .project_store(project_id)?
        .get("agents", &view.leader_id)?
        .and_then(|row| decode_agent(&row))
        .is_some_and(|agent| agent.status == AgentStatus::Retired);
    Ok((!retired).then_some(view.leader_id))
}

pub(super) fn admitted_work(
    registry: &AgentRegistry,
    project_id: &str,
) -> Result<
    Vec<wefton_feature_ports::agents::AdmittedWorkSummary>,
    wefton_foundation::core_error::WeftonError,
> {
    let registry = registry.clone();
    require_project(&registry, project_id)?;
    Ok(Vec::new())
}

pub(super) fn bindings(
    registry: &AgentRegistry,
    project_id: &str,
) -> Result<
    Vec<wefton_contracts::usage_records::UsageBinding>,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::proto_vocab::PluginState;
    use wefton_contracts::usage_records::PoolModelAssociation;
    use wefton_feature_ports::plugins::PluginService;

    let registry = registry.clone();
    require_project(&registry, project_id)?;
    let inventory = registry
        ._services
        .as_ref()
        .and_then(|services| services.manifest_inventory().ok())
        .unwrap_or_default();
    let agents = project_agents(&registry, project_id)?;
    let mut out = Vec::with_capacity(agents.len());
    for agent in &agents {
        if !has_seat_runtime(&agent.runtime_plugin_id, agent.role == AgentRole::Leader) {
            continue;
        }
        let mut binding = binding_of(agent);
        if let Some(entry) = inventory.iter().find(|e| e.id == agent.runtime_plugin_id) {
            let status_label = match entry.state {
                PluginState::Ready => "READY",
                PluginState::Removed => "REMOVED",
                PluginState::Disabled => "DISABLED",
                _ => "UNVERIFIED",
            };
            binding
                .statuses
                .insert("plugin".to_string(), status_label.to_string());
            if entry.state == PluginState::Ready
                && let Some(exe_path) = entry.path.as_deref()
            {
                let path = std::path::Path::new(exe_path);
                if path.is_absolute() && path.is_file() {
                    binding
                        .statuses
                        .insert("executable".to_string(), exe_path.to_string());
                    if !entry.digest.is_empty() {
                        binding
                            .statuses
                            .insert("digest".to_string(), entry.digest.clone());
                    }
                    // The one name of the runtime's sign-in: the turn
                    // writer and every reader share it. The digest
                    // stays an informational status, never the key.
                    binding.opaque_source_binding =
                        wefton_contracts::usage_records::signin_source_binding(
                            &agent.runtime_plugin_id,
                        );
                    if binding.pool_model_associations.is_empty() {
                        binding.pool_model_associations.push(PoolModelAssociation {
                            pool: "default".to_string(),
                            model_scope: None,
                        });
                    }
                    binding.configured = true;
                }
            }
        }
        out.push(binding);
    }
    Ok(out)
}

pub(super) fn capabilities(
    registry: &AgentRegistry,
    runtime_id: &str,
) -> Result<
    Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::proto_vocab::{CapabilityLevel, PluginState};
    use wefton_contracts::usage_records::{
        ModeCapability, RuntimeCapabilityRecord, usage_reading_capability_key,
    };
    use wefton_feature_ports::plugins::PluginService;

    if runtime_id.is_empty() {
        return Ok(Vec::new());
    }
    let inventory = registry
        ._services
        .as_ref()
        .and_then(|services| services.manifest_inventory().ok())
        .unwrap_or_default();
    let Some(entry) = inventory.iter().find(|e| e.id == runtime_id) else {
        return Ok(Vec::new());
    };
    if entry.state != PluginState::Ready
        || !entry.path.as_deref().is_some_and(|p| {
            std::path::Path::new(p).is_absolute() && std::path::Path::new(p).is_file()
        })
    {
        return Ok(Vec::new());
    }
    let mode = usage_reading_capability_key();
    let mut caps = BTreeMap::new();
    caps.insert(mode.clone(), CapabilityLevel::Native);
    Ok(vec![RuntimeCapabilityRecord {
        runtime_id: entry.id.clone(),
        runtime_version: entry.plugin_version.clone(),
        modes: vec![ModeCapability {
            mode,
            capabilities: caps,
        }],
        probed_at: registry._clock.now(),
        evidence_refs: if entry.digest.is_empty() {
            Vec::new()
        } else {
            vec![entry.digest.clone()]
        },
    }])
}

pub(super) fn wait_agent_lock(
    registry: &AgentRegistry,
    request: &wefton_feature_ports::agents::AgentLockRequest,
    wait: std::time::Duration,
) -> Result<
    Box<dyn wefton_feature_ports::agents::AgentLockHandle>,
    wefton_foundation::core_error::WeftonError,
> {
    let Some(probe) = registry._probe.clone() else {
        return Err(resolve_parts::service_unavailable());
    };
    let locks =
        crate::agent_lock::agent_locks(registry._state.clone(), registry._clock.clone(), probe);
    crate::agent_lock::wait_agent_lock(&locks, request, wait)
}

pub(super) fn get_agent(
    registry: &AgentRegistry,
    agent_id: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    projections::get(registry, agent_id)
}

pub(super) fn resolve_agent_id(
    registry: &AgentRegistry,
    reference: &str,
    project_id: Option<&str>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    super::resolve_agent_id(registry, reference, project_id)
}

pub(super) fn list_agent_rows(
    registry: &AgentRegistry,
    project_id: &str,
    status: Option<&str>,
    role: Option<&str>,
    all: bool,
) -> Result<Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError>
{
    projections::list(registry, project_id, status, role, all)
}

pub(super) fn spawn_agent(
    registry: &AgentRegistry,
    request: &wefton_feature_ports::agents::SpawnRequest,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    spawn_impl(registry, request, None)
}

pub(super) fn spawn_for_request(
    registry: &AgentRegistry,
    request: &wefton_feature_ports::agents::SpawnRequest,
    request_id: &str,
) -> Result<JsonValue, WeftonError> {
    if request_id.trim().is_empty() {
        return Err(coded_error(
            ErrorCode::InvalidInput,
            "empty request id".into(),
            None,
            &[],
        ));
    }
    spawn_impl(registry, request, Some(request_id))
}

fn spawn_impl(
    registry: &AgentRegistry,
    request: &wefton_feature_ports::agents::SpawnRequest,
    request_id: Option<&str>,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let role = checked_spawn_role(request)?;
    let services = registry
        ._services
        .as_ref()
        .ok_or_else(resolve_parts::service_unavailable)?;
    let lifecycle = crate::agent_lifecycle::agent_lifecycle(
        registry._state.clone(),
        services.clone(),
        services.clone(),
        services.clone(),
        std::sync::Arc::new(registry.clone()),
        registry._clock.clone(),
    );
    spawn_built(&lifecycle, role, request, request_id)
}

pub(super) fn spawn_with_lifecycle(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    request: &wefton_feature_ports::agents::SpawnRequest,
    request_id: Option<&str>,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let role = checked_spawn_role(request)?;
    spawn_built(lifecycle, role, request, request_id)
}

fn checked_spawn_role(
    request: &wefton_feature_ports::agents::SpawnRequest,
) -> Result<wefton_policy_rules::rbac::AgentRole, wefton_foundation::core_error::WeftonError> {
    use wefton_policy_rules::rbac::AgentRole;
    let role = match request.role.as_str() {
        "leader" => AgentRole::Leader,
        "worker" | "engineer" => AgentRole::Worker,
        "researcher" => AgentRole::Researcher,
        "dispatcher" => AgentRole::Dispatcher,
        "integrator" => AgentRole::Integrator,
        "reviewer" => AgentRole::Reviewer,
        _ => {
            return Err(coded_error(
                ErrorCode::InvalidInput,
                "invalid agent role".into(),
                Some("role_invalid"),
                &[],
            ));
        }
    };
    if request.task_class.is_some() {
        return Err(coded_error(
            ErrorCode::Unsupported,
            "task-class spawn is unavailable".into(),
            Some("task_class_unavailable"),
            &[],
        ));
    }
    Ok(role)
}

fn spawn_built(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    role: wefton_policy_rules::rbac::AgentRole,
    request: &wefton_feature_ports::agents::SpawnRequest,
    request_id: Option<&str>,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let request = crate::agent_lifecycle::SpawnRequest {
        project_id: request.project_id.clone(),
        role,
        actor: request.actor.clone(),
        runtime: request.runtime.clone(),
        parent: request.parent.clone(),
        model: request.model.clone(),
        effort: request.effort.clone(),
        worktree: request.worktree.clone(),
        worktree_of: request.worktree_of.clone(),
        refs: request
            .refs
            .iter()
            .map(|(agent_id, alias)| AgentRef {
                agent_id: agent_id.clone(),
                alias: alias.clone(),
            })
            .collect(),
        options: request.options.clone(),
        no_create_worktree: request.no_create_worktree,
        purpose: request.purpose.clone(),
        name: request.name.clone(),
    };
    let result = crate::agent_lifecycle::spawn_for_request(lifecycle, &request, request_id)?;
    let mut fields = crate::agent_lifecycle::record_fields(&request, &result.agent)?;
    fields.insert("id".into(), JsonValue::String(result.agent.id.clone()));
    fields.insert("version".into(), JsonValue::Number(JsonNumber::Unsigned(1)));
    fields.insert("currentTurn".into(), JsonValue::Null);
    let mut warnings = result.warnings;
    if let Some(note) = result.note {
        warnings.push(note);
    }
    if let Some(worktree) = result.worktree.filter(|record| record.created) {
        if let Some(branch) = &worktree.branch {
            fields.insert("branch".into(), JsonValue::String(branch.clone()));
        }
        if let Some(branch) = worktree.branch {
            warnings.push(format!(
                "created worktree {} on branch {branch}",
                worktree.path
            ));
        } else {
            warnings.push(format!("created worktree {}", worktree.path));
        }
    }
    fields.insert(
        "warnings".into(),
        JsonValue::Array(warnings.into_iter().map(JsonValue::String).collect()),
    );
    fields.insert(
        "modelSource".into(),
        JsonValue::String(
            if request.model.is_some() || request.effort.is_some() {
                "explicit"
            } else {
                "assignment"
            }
            .into(),
        ),
    );
    Ok(JsonValue::Object(fields))
}

pub(super) fn retire_agent(
    _registry: &AgentRegistry,
    _request: &wefton_feature_ports::agents::RetireRequest,
) -> Result<Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError>
{
    Err(resolve_parts::service_unavailable())
}

pub(super) fn get_agent_refs(
    registry: &AgentRegistry,
    agent_id: &str,
) -> Result<Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError>
{
    projections::refs(registry, agent_id)
}

pub(super) fn inspect_agent(
    registry: &AgentRegistry,
    agent_id: &str,
    limit: u32,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    projections::inspect(registry, agent_id, limit)
}

pub(super) fn leader_status(
    registry: &AgentRegistry,
    project_id: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    projections::leader_status(registry, project_id)
}

#[rustfmt::skip]
pub(super) fn transfer_leadership(
    registry: &AgentRegistry,
    project_id: &str,
    actor: &str,
    target_agent_id: &str,
    expected_epoch: u64,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    require_project(registry, project_id)?;
    let leases = crate::lease_store::lease_store(registry._state.clone(), Duration::from_millis(crate::lease_store::default_lease_ttl_ms()))?;
    let leadership = crate::leadership::leadership(registry._state.clone(), leases);
    let request = crate::lease_store::TransferRequest { actor: actor.into(), target_agent_id: target_agent_id.into(), expected_epoch };
    let view = crate::leadership::transfer_leadership(&leadership, project_id, &request, registry._clock.now())?;
    Ok(JsonValue::Object([
        ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(view.epoch))),
        ("leaderId".into(), JsonValue::String(view.leader_id)),
        ("expiresAt".into(), JsonValue::String(crate::lease_store::lease_time_text(view.expires_at))),
    ].into()))
}

#[rustfmt::skip]
pub(super) fn transfer_leadership_as_operator(
    registry: &AgentRegistry,
    project_id: &str,
    actor: &str,
    target_agent_id: &str,
    expected_epoch: u64,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    require_project(registry, project_id)?;
    let leases = crate::lease_store::lease_store(registry._state.clone(), Duration::from_millis(crate::lease_store::default_lease_ttl_ms()))?;
    let leadership = crate::leadership::leadership(registry._state.clone(), leases);
    let view = crate::leadership::transfer_leadership_as_operator(&leadership, project_id, actor, target_agent_id, expected_epoch, registry._clock.now())?;
    Ok(JsonValue::Object([
        ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(view.epoch))),
        ("leaderId".into(), JsonValue::String(view.leader_id)),
        ("expiresAt".into(), JsonValue::String(crate::lease_store::lease_time_text(view.expires_at))),
    ].into()))
}

pub(super) fn insights_for(
    _registry: &AgentRegistry,
    _project_id: &str,
    _actor: &str,
    _since: Option<&str>,
    _group_by: &[String],
    _min_sample: u64,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    Err(resolve_parts::service_unavailable())
}

pub(super) fn say_agent(
    _registry: &AgentRegistry,
    _request: &wefton_feature_ports::messages::SayRequest,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    Err(resolve_parts::service_unavailable())
}

pub(super) fn ask_agent(
    _registry: &AgentRegistry,
    _request: &wefton_feature_ports::sessions::AskRequest,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    Err(resolve_parts::service_unavailable())
}

pub(super) fn begin_ask(
    registry: &AgentRegistry,
    request: &wefton_feature_ports::sessions::AskRequest,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let services = registry
        ._services
        .as_ref()
        .ok_or_else(resolve_parts::service_unavailable)?;

    let agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService> =
        std::sync::Arc::new(registry.clone());
    let sender = crate::agent_dispatch::message_request_sender(
        registry._state.clone(),
        agents,
        services.clone(),
        registry._clock.clone(),
    );
    let dispatch = crate::agent_dispatch::agent_dispatch(
        registry._state.clone(),
        std::sync::Arc::new(registry.clone()),
        services.clone(),
        services.clone(),
        services.clone(),
        services.clone(),
    )
    .with_request_sender(sender);
    let request = crate::agent_dispatch::AskRequest {
        routing: request.routing.clone(),
        agent: request.agent.clone(),
        text: request.text.clone(),
        actor: request.actor.clone(),
        project_id: request.project_id.clone(),
        from: request.from.clone(),
        request_id: request.request_id.clone(),
        task: request.task.clone(),
        task_assign: request.task_assign,
        task_tier: request.task_tier.clone(),
        write: request.write,
        model: request.model.clone(),
        effort: request.effort.clone(),
        named_choice: request.named_choice.clone(),
        timeout_min: request.timeout_min,
        context: request.context.clone(),
        ignore_quota: request.ignore_quota,
        kind: request.kind.clone(),
        files: request.files.clone(),
    };
    let result = crate::agent_dispatch::begin_ask(&dispatch, &request)?;
    let store = registry._state.project_store(&result.project_id)?;
    let mut task_tier = JsonValue::Null;
    let mut assignee = JsonValue::Null;
    let decision = if let Some(id) = &result.task_id
        && let Some(task) = store.get("tasks", id)?
    {
        // RunStart holds the owner before assignment. Answer from the same
        // post-queue task snapshot as the tier and dependencies, also on replay.
        if let Some(JsonValue::String(owner)) = task.fields.get("assignee") {
            assignee = JsonValue::String(owner.clone());
        }
        // The dispatcher's hand-off hint needs the tier of this same task.
        if let Some(JsonValue::String(tier)) = task.fields.get("tier") {
            task_tier = JsonValue::String(tier.clone());
        }
        wefton_messages::task_lifecycle::task_dependency_decision(
            registry._state.machine_store(),
            wefton_state_ports::store::RecordReader::Store(store),
            &task,
        )?
    } else {
        Default::default()
    };
    let waiting_for = decision.waiting.into_iter().chain(decision.closed);
    Ok(JsonValue::Object(std::collections::BTreeMap::from([
        ("runId".into(), JsonValue::String(result.run_id)),
        (
            "requestMessageId".into(),
            JsonValue::String(result.request_message_id),
        ),
        ("agentId".into(), JsonValue::String(result.agent_id)),
        ("projectId".into(), JsonValue::String(result.project_id)),
        ("requestId".into(), JsonValue::String(result.request_id)),
        (
            "taskId".into(),
            result.task_id.map_or(JsonValue::Null, JsonValue::String),
        ),
        ("taskChanged".into(), JsonValue::Bool(result.task_changed)),
        ("taskTier".into(), task_tier),
        ("assignee".into(), assignee),
        (
            "waitingFor".into(),
            JsonValue::Array(waiting_for.into_iter().map(JsonValue::String).collect()),
        ),
    ])))
}

pub(super) fn wait_run(
    _registry: &AgentRegistry,
    _run_id: &str,
    _timeout: std::time::Duration,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    Err(resolve_parts::service_unavailable())
}

pub(super) fn agent_runs(
    _registry: &AgentRegistry,
    _agent: Option<&str>,
    _project_id: Option<&str>,
    _finalize: Option<&str>,
    _actor: Option<&str>,
    _force: bool,
    _reason: Option<&str>,
) -> Result<Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError>
{
    Err(resolve_parts::service_unavailable())
}

pub(super) fn request_status(
    _registry: &AgentRegistry,
    _project_id: &str,
    _request_message_id: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    Err(resolve_parts::service_unavailable())
}

pub(super) fn runner_status(
    _registry: &AgentRegistry,
    _project_id: &str,
    _actor: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    Err(resolve_parts::service_unavailable())
}

pub(super) fn active_worktree_count(
    _registry: &AgentRegistry,
    _project_id: &str,
) -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Err(resolve_parts::service_unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn spawn_role_validation_accepts_alias_and_new_roles() {
        use wefton_policy_rules::rbac::AgentRole;
        let mut request = wefton_feature_ports::agents::SpawnRequest {
            project_id: "p".into(),
            role: "worker".into(),
            actor: "human:test".into(),
            runtime: None,
            parent: None,
            model: None,
            effort: None,
            worktree: None,
            worktree_of: None,
            refs: vec![],
            options: vec![],
            no_create_worktree: false,
            purpose: None,
            name: None,
            task_class: None,
        };
        for (wire, role) in [
            ("leader", AgentRole::Leader),
            ("worker", AgentRole::Worker),
            ("engineer", AgentRole::Worker),
            ("reviewer", AgentRole::Reviewer),
            ("researcher", AgentRole::Researcher),
            ("dispatcher", AgentRole::Dispatcher),
        ] {
            request.role = wire.into();
            assert_eq!(checked_spawn_role(&request).unwrap(), role);
        }
        for wire in ["lead", "", "Engineer "] {
            request.role = wire.into();
            let error = checked_spawn_role(&request).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("role_invalid".into()))
            );
        }
    }

    struct PoisonState;
    impl wefton_state_ports::store::StatePorts for PoisonState {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            panic!("store")
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            panic!("audit")
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            panic!("filesystem")
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            panic!("credentials")
        }
        fn project_store(
            &self,
            _: &str,
        ) -> Result<
            &dyn wefton_state_ports::store::StorePort,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("project store")
        }
    }
    struct PoisonClock;
    impl wefton_execution_ports::clock::ClockPort for PoisonClock {
        fn now(&self) -> std::time::SystemTime {
            panic!("clock")
        }
        fn sleep(&self, _: u64) {
            panic!("sleep")
        }
        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<
            wefton_contracts::platform_policy_records::ClockReconcileResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("reconcile")
        }
    }
    fn legacy() -> AgentRegistry {
        agent_registry(Arc::new(PoisonState), Arc::new(PoisonClock))
    }

    #[test]
    fn apr_legacy_constructor_none() {
        let registry = legacy();
        assert!(registry._mode_probe.is_none());
        assert!(registry._probe_inputs.is_none());
        assert!(
            wefton_feature_ports::agents::AgentService::capabilities(&registry, "runtime")
                .expect("capabilities")
                == vec![],
            "empty projection"
        );
    }

    #[test]
    fn apr_unbound_never_absent() {
        let registry = legacy();
        let projection =
            wefton_feature_ports::agents::AgentService::capabilities(&registry, "runtime")
                .expect("legacy query succeeds");
        assert!(
            projection == vec![],
            "unbound query has no capability evidence"
        );
    }
    struct PoisonPorts;
    impl wefton_feature_ports::sessions::SessionService for PoisonPorts {
        fn run_host(
            &self,
            _request: &wefton_feature_ports::sessions::SessionHostRequest,
        ) -> Result<
            wefton_feature_ports::sessions::SessionHostOutcome,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn session_command(
            &self,
            _command: &wefton_feature_ports::sessions::SessionCommand,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected sibling call")
        }
        fn start_turn(
            &self,
            _request: &wefton_contracts::turn_contract::TurnRequest,
            _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<
            wefton_contracts::turn_contract::TurnResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn cancel_turn(
            &self,
            _request: &wefton_contracts::turn_contract::CancellationRequest,
        ) -> Result<
            wefton_contracts::turn_contract::CloseResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn close_session(
            &self,
            _request: &wefton_contracts::turn_contract::CloseRequest,
        ) -> Result<
            wefton_contracts::turn_contract::CloseResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn assemble_prompt(
            &self,
            _session_id: &str,
        ) -> Result<
            wefton_feature_ports::sessions::PromptAssembly,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn claim_work(
            &self,
            _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
        ) -> Result<
            wefton_contracts::platform_tree_records::WorkClaimResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn latest_event(
            &self,
            _project_id: &str,
        ) -> Result<
            wefton_contracts::usage_outcome_records::UsageLifecycleEvent,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn run_durations(
            &self,
            _project_id: &str,
            _run_ids: &[String],
        ) -> Result<
            Vec<wefton_feature_ports::sessions::RunDuration>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn ask_agent(
            &self,
            _request: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<
            wefton_feature_ports::sessions::AskHandle,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn begin_ask(
            &self,
            _request: &wefton_feature_ports::sessions::AskRequest,
        ) -> Result<
            wefton_feature_ports::sessions::AskHandle,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn run_status(
            &self,
            _run_id: &str,
        ) -> Result<
            wefton_feature_ports::sessions::RunRecord,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn wait_run(
            &self,
            _run_id: &str,
            _timeout: std::time::Duration,
        ) -> Result<
            wefton_feature_ports::sessions::RunRecord,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn agent_runs(
            &self,
            _agent: Option<&str>,
            _project_id: Option<&str>,
            _finalize: Option<&str>,
            _actor: Option<&str>,
            _force: bool,
            _reason: Option<&str>,
        ) -> Result<
            Vec<wefton_feature_ports::sessions::RunListRow>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn request_status(
            &self,
            _project_id: &str,
            _request_message_id: &str,
        ) -> Result<
            wefton_foundation::core_error::JsonValue,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn stop_session(
            &self,
            _agent: &str,
            _actor: &str,
            _project: Option<&str>,
            _grace: Option<std::time::Duration>,
            _force_unconfirmed: bool,
        ) -> Result<
            wefton_foundation::core_error::JsonValue,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn runner_status(
            &self,
            _project_id: &str,
            _actor: &str,
        ) -> Result<
            wefton_foundation::core_error::JsonValue,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
        fn reconcile_runs(
            &self,
            _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
        ) -> Result<
            Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected sibling call")
        }
    }
    impl wefton_state_ports::filesystem::FilesystemPort for PoisonPorts {
        fn entry_stat(
            &self,
            _path: &std::path::Path,
        ) -> Result<
            wefton_state_ports::filesystem::EntryStat,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn real_path(
            &self,
            _path: &std::path::Path,
        ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
        fn readable_dir(
            &self,
            _path: &std::path::Path,
        ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
        fn checked_path(
            &self,
            _path: &std::path::Path,
            _allow_missing: bool,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn acquire(
            &self,
            _request: &wefton_state_ports::filesystem::AcquisitionRequest,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn allocate_disposable_copy(
            &self,
            _source: &wefton_state_ports::filesystem::AcquisitionRequest,
            _cwd: &std::path::Path,
            _parent: &std::path::Path,
        ) -> Result<
            wefton_state_ports::filesystem::DisposableCopy,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn disk_space(
            &self,
            _path: &std::path::Path,
        ) -> Result<(u64, u64), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
    }
    impl wefton_state_ports::filesystem::LocalFolderGuard for PoisonPorts {
        fn assert_local_folder(
            &self,
            _folder: &std::path::Path,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
    }
    impl wefton_state_ports::credentials::AgentTokenIssuer for PoisonPorts {
        fn issue_agent_token(
            &self,
            _agent_id: &str,
            _project_id: &str,
            _ttl_seconds: u64,
        ) -> Result<String, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
    }
    impl wefton_state_ports::credentials::AgentTokenVerifier for PoisonPorts {
        fn verify_agent_token(
            &self,
            _token: &str,
        ) -> Result<
            wefton_state_ports::credentials::AgentTokenClaims,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
    }
    impl wefton_execution_ports::process::ProcessPort for PoisonPorts {
        fn wait_exit(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        ) -> Result<
            Option<wefton_execution_ports::process::ChildExit>,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn spawn_detached(
            &self,
            _request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn spawn(
            &self,
            _request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<
            wefton_execution_ports::process::ChildHandle,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn check_fresh_identity(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<
            wefton_contracts::platform_tree_records::TreeLivenessResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn sample_activity(
            &self,
            _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        ) -> Result<
            wefton_contracts::activity_event::ProcessActivitySample,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn close_tree(
            &self,
            _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<
            wefton_contracts::platform_tree_records::TreeCloseResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn cancellation_requested(
            &self,
            _cancel_ref: &str,
        ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
    }
    impl wefton_execution_ports::process::LocalProbePort for PoisonPorts {
        fn probe_local_executable(
            &self,
            _request: &wefton_execution_ports::process::LocalProbeRequest,
        ) -> Result<
            wefton_execution_ports::process::LocalProbeResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn is_pid_alive(
            &self,
            _pid: u32,
        ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
    }
    impl wefton_execution_ports::process::StatusExclusionPort for PoisonPorts {
        fn exclude_from_status(
            &self,
            _repo: &std::path::Path,
            _entry: &str,
            _git: &wefton_foundation::git_repo::GitRepo,
        ) -> wefton_execution_ports::process::StatusExcludeOutcome {
            panic!("unexpected port call")
        }
    }
    impl wefton_execution_ports::isolation_backend::IsolationBackend for PoisonPorts {
        fn engine_command(
            &self,
            _argv: &[String],
            _timeout: std::time::Duration,
        ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
        fn engine_command_tail(
            &self,
            _argv: &[String],
            _timeout: std::time::Duration,
            _max_bytes: usize,
        ) -> Result<(i32, Vec<u8>, bool), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
        fn probe(
            &self,
            _request: &wefton_contracts::platform_records::BackendProbeRequest,
        ) -> Result<
            wefton_contracts::platform_records::BackendProbeResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn spawn(
            &self,
            _request: &wefton_contracts::platform_records::BackendSpawnRequest,
        ) -> wefton_contracts::platform_records::BackendLaunchResult {
            panic!("unexpected port call")
        }
        fn network_apply(
            &self,
            _request: &wefton_contracts::platform_records::NetworkApplyRequest,
        ) -> Result<
            wefton_execution_ports::isolation_backend::NetworkApplyResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn exec_bounded(
            &self,
            _request: &wefton_contracts::platform_records::BoundedExecRequest,
        ) -> Result<
            wefton_execution_ports::isolation_backend::BoundedExecResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn run_check(
            &self,
            _request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
            _clock: &dyn wefton_execution_ports::clock::ClockPort,
            _cancel: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
            _on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
        ) -> Result<
            wefton_execution_ports::isolation_backend::CheckExecutionResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
    }
    impl wefton_execution_ports::runner_host::RunnerHostPort for PoisonPorts {
        fn daemon_spawn_request(
            &self,
            _project_id: &str,
        ) -> Result<
            wefton_execution_ports::process::ProcessSpawnRequest,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn self_pid(&self) -> Result<u32, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
        fn process_start_identity(
            &self,
            _pid: u32,
            _timeout: std::time::Duration,
        ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError>
        {
            panic!("unexpected port call")
        }
        fn terminate_tree(
            &self,
            _pid: u32,
            _expected_start: Option<std::time::SystemTime>,
            _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
            _timeout: std::time::Duration,
        ) -> Result<
            wefton_execution_ports::runner_host::RunnerTerminationOutcome,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
    }
    impl wefton_execution_ports::platform::RegistrationPort for PoisonPorts {
        fn plan(
            &self,
            _request: &wefton_execution_ports::platform::RegistrationPlanRequest,
        ) -> Result<
            wefton_contracts::platform_recovery_records::RegistrationResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn apply(
            &self,
            _request: &wefton_execution_ports::platform::RegistrationApplyRequest,
            _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
        ) -> Result<
            wefton_contracts::platform_recovery_records::RegistrationResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn disable(
            &self,
            _request: &wefton_execution_ports::platform::RegistrationDisableRequest,
            _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
        ) -> Result<
            wefton_contracts::platform_recovery_records::RegistrationResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn remove(
            &self,
            _request: &wefton_execution_ports::platform::RegistrationRemoveRequest,
            _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
        ) -> Result<
            wefton_contracts::platform_recovery_records::RegistrationResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
    }
    impl wefton_execution_ports::http::HttpPort for PoisonPorts {
        fn transfer_from_hosts(
            &self,
            _request: &wefton_execution_ports::http::HttpTransferRequest,
            _hosts: &[String],
            _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
        ) -> Result<
            wefton_execution_ports::http::HttpTransferResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn transfer(
            &self,
            _request: &wefton_execution_ports::http::HttpTransferRequest,
        ) -> Result<
            wefton_execution_ports::http::HttpTransferResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
    }
    impl wefton_execution_ports::os_events::OsEventSource for PoisonPorts {
        fn observe_clock(
            &self,
            _clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<
            wefton_contracts::platform_policy_records::OperationClock,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
        fn run(
            &self,
            _scope: &wefton_contracts::platform_records::PlatformScope,
            _deadline: &wefton_contracts::platform_records::PlatformDeadline,
            _on_event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent),
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            panic!("unexpected port call")
        }
    }
    impl wefton_execution_ports::transport::TransportPort for PoisonPorts {
        fn open_runtime(
            &self,
            _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
        ) -> Result<String, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected transport call")
        }
        fn send_turn(
            &self,
            _request: &wefton_contracts::turn_contract::TurnRequest,
            _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<
            wefton_contracts::turn_contract::TurnResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected transport call")
        }
        fn steer(
            &self,
            _request: &wefton_contracts::steer::SteerRequest,
        ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>
        {
            panic!("unexpected transport call")
        }
        fn interrupt(
            &self,
            _request: &wefton_contracts::turn_contract::CancellationRequest,
        ) -> Result<
            wefton_contracts::turn_contract::TurnResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected transport call")
        }
        fn resume_runtime(
            &self,
            _runtime_session_id: &str,
            _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
        ) -> Result<String, wefton_foundation::core_error::WeftonError> {
            panic!("unexpected transport call")
        }
        fn drain(
            &self,
            _request: &wefton_contracts::turn_contract::CloseRequest,
        ) -> wefton_contracts::turn_contract::CloseResult {
            panic!("unexpected transport call")
        }
    }
    impl wefton_execution_ports::transport::RuntimeProbeInputPort for PoisonPorts {
        fn context(
            &self,
            _runtime_id: &str,
        ) -> Result<
            wefton_contracts::usage_records::RuntimeProbeContextInput,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected port call")
        }
    }

    #[test]
    fn apr_construct_binds_zero_calls() {
        use wefton_execution_ports::compose::ExecutionInputs;
        use wefton_feature_ports::compose::{
            BoundService, ServiceSlot, bind_service, bound_service, service_graph, service_handles,
        };
        let poison = Arc::new(PoisonPorts);
        let reader: Arc<dyn wefton_execution_ports::transport::RuntimeProbeInputPort> =
            Arc::new(PoisonPorts);
        let state = wefton_state_ports::compose::StateInputs {
            state: Arc::new(PoisonState),
            filesystem: poison.clone(),
            folder_guard: poison.clone(),
            token_issuer: poison.clone(),
            token_verifier: poison.clone(),
            held: Arc::new(wefton_foundation::redact::held_value_registry()),
            data_dir: std::path::PathBuf::from("agents-probe-slot-fixture"),
        };
        struct NoGit;
        impl wefton_execution_ports::process::GitRunPort for NoGit {
            fn run_git(
                &self,
                _: &std::path::Path,
                _: &[String],
                _: &wefton_contracts::child_env::ChildEnvironment,
                _: Option<&[u8]>,
                _repo: &wefton_foundation::git_repo::GitRepo,
            ) -> Result<
                wefton_execution_ports::process::GitRunOutput,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected Git call")
            }
        }
        let execution = ExecutionInputs {
            child_environment: Default::default(),
            git_run: Arc::new(NoGit),
            process: poison.clone(),
            probe: poison.clone(),
            backend: poison.clone(),
            verification_probe: None,
            retained_backend: None,
            registration: poison.clone(),
            http: poison.clone(),
            clock: Arc::new(PoisonClock),
            platform_scope: wefton_contracts::platform_records::PlatformScope {
                os: "fixture".into(),
                user_identity: "fixture".into(),
                data_dir_identity: "fixture".into(),
                project_id: None,
            },
            transports: vec![poison.clone()],
            status_exclusion: poison.clone(),
            runner_host: poison.clone(),
            os_events: poison.clone(),
            runtime_probe_inputs: reader.clone(),
        };
        let graph = service_graph(1).expect("graph");
        let handles = Arc::new(service_handles(&graph));
        bind_service(&handles, BoundService::Sessions(poison.clone())).expect("bind sibling");
        let before = Arc::strong_count(&reader);
        super::super::construct(&state, &execution, &handles).expect("construct");
        assert_eq!(
            Arc::strong_count(&reader),
            before + 1,
            "same reader retained once"
        );
        assert!(
            matches!(
                bound_service(&handles, ServiceSlot::Agents).expect("bound"),
                BoundService::Agents(_)
            ),
            "Agents slot bound"
        );
        let mut registry = legacy();
        bind_probe(&mut registry, &state, &execution, &handles);
        assert!(
            Arc::ptr_eq(registry._probe_inputs.as_ref().expect("reader"), &reader),
            "selected reader"
        );
        let context = crate::runtime_caps::ProbeContext {
            runtime: "runtime".into(),
            version_hash: "hash".into(),
            manifest_revision: "revision".into(),
            mode: "exec".into(),
            protocol_version: None,
            os: "linux".into(),
            arch: "fixture".into(),
            isolation_profile: "fixture".into(),
            auth_principal: "fixture".into(),
            model: None,
            effort: None,
        };
        let result = registry._mode_probe.as_ref().expect("provider").probe_mode(
            &context,
            crate::runtime_caps::ProbeMode::Steering,
            std::time::Duration::from_secs(1),
        );
        match result {
            Err(error) => {
                assert_eq!(
                    error.code,
                    wefton_foundation::core_error::ErrorCode::Unsupported
                );
                assert_eq!(error.message, "service dependency unavailable");
                assert!(error.details.is_empty(), "refusal details");
            }
            Ok(_) => panic!("provider must refuse"),
        }
    }

    fn forward_request(text: &str) -> wefton_feature_ports::sessions::AskRequest {
        wefton_feature_ports::sessions::AskRequest {
            routing: None,
            agent: "worker".into(),
            text: text.into(),
            actor: "human:test".into(),
            project_id: None,
            from: None,
            request_id: None,
            task: None,
            task_assign: false,
            task_tier: None,
            write: false,
            model: None,
            effort: None,
            named_choice: Default::default(),
            timeout_min: None,
            context: None,
            ignore_quota: false,
            kind: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn r5_service_begin_ask_forwards() {
        use wefton_feature_ports::agents::AgentService;
        use wefton_feature_ports::compose::{service_graph, service_handles};
        let unbound = legacy();
        let error = unbound
            .begin_ask(&forward_request("hello"))
            .expect_err("unbound refuses");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Unsupported
        );
        assert_eq!(error.message, "service dependency unavailable");

        let graph = service_graph(1).expect("graph");
        let mut registry = legacy();
        registry._services = Some(Arc::new(service_handles(&graph)));
        let error = registry
            .begin_ask(&forward_request("   "))
            .expect_err("dispatch validation");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::InvalidInput
        );
        assert!(
            error.message.contains("non-empty text"),
            "{}",
            error.message
        );
    }
}
