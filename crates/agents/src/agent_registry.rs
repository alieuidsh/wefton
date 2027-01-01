use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use wefton_contracts::proto_vocab::{DeliveryState, MessageType};
use wefton_contracts::usage_records::UsageBinding;
use wefton_execution_ports::transport::RuntimeWriteAccess;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::StoredRecord;

mod projections;
mod records;
mod resolve_parts;
mod service;
mod spawn_claim;

pub(crate) use records::decode_agent;
use records::*;

use resolve_parts::{decode_model_source, decode_role, decode_status, status_text};
pub(crate) use wefton_foundation::runtime_time::days_from_civil;
pub(crate) use wefton_foundation::runtime_time::parse_iso_time;

const AGENTS_COLLECTION: &str = "agents";
const PROJECTS_COLLECTION: &str = "projects";
const MESSAGES_COLLECTION: &str = "messages";
const SESSIONS_COLLECTION: &str = "runtime-sessions";
const REF_LIMIT: usize = 8;
const INSPECT_LIMIT_MIN: u32 = 1;
const INSPECT_LIMIT_MAX: u32 = 100;

type Fields = BTreeMap<String, JsonValue>;

/// A leader seated without a runtime stays on the roster. Its placeholder
/// names no vendor program to meter, monitor or advertise.
pub fn has_seat_runtime(runtime: &str, is_leader: bool) -> bool {
    !(is_leader && runtime == "none")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentStatus {
    Idle,
    Busy,
    Retired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSelectionSource {
    Route,
    Cell,
    Explicit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSelection {
    pub model: crate::agent_registry::ModelSelectionSource,
    pub effort: crate::agent_registry::ModelSelectionSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRef {
    pub agent_id: String,
    pub alias: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentTurn {
    pub turn_id: String,
    pub session_id: String,
    pub message_id: String,
    pub started_at: std::time::SystemTime,
    pub last_event_at: Option<std::time::SystemTime>,
    pub write: bool,
    pub run_id: Option<String>,
    pub owner_epoch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRecord {
    pub id: String,
    pub project_id: String,
    pub name: Option<String>,
    pub role: wefton_policy_rules::rbac::AgentRole,
    pub runtime_plugin_id: String,
    pub model_id: Option<String>,
    pub model_selection: crate::agent_registry::ModelSelection,
    pub effort: Option<String>,
    pub parent_agent_id: Option<String>,
    pub spawned_by_agent_id: Option<String>,
    pub permissions: Vec<String>,
    pub worktree: Option<String>,
    pub worktree_of: Option<String>,
    pub purpose: Option<String>,
    pub options: Option<std::collections::BTreeMap<String, String>>,
    pub refs: Vec<crate::agent_registry::AgentRef>,
    pub status: crate::agent_registry::AgentStatus,
    pub created_at: std::time::SystemTime,
    pub current_turn: Option<crate::agent_registry::CurrentTurn>,
    pub retired_at: Option<std::time::SystemTime>,
    pub retired_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffectedRef {
    pub agent_id: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefView {
    pub agent_id: String,
    pub alias: String,
    pub name: Option<String>,
    pub worktree: Option<String>,
    pub status: Option<crate::agent_registry::AgentStatus>,
}

#[derive(Clone)]
pub struct AgentRegistry {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    _mode_probe: Option<std::sync::Arc<dyn crate::runtime_caps::ModeProbe + Send + Sync>>,
    _probe_inputs:
        Option<std::sync::Arc<dyn wefton_execution_ports::transport::RuntimeProbeInputPort>>,
    _services: Option<std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>>,
    _runner: Option<crate::runner_svc::RunnerService>,
    _probe: Option<std::sync::Arc<dyn wefton_execution_ports::process::LocalProbePort>>,
}

/// A single lease snapshot distinguishes a vacant seat from another holder.
pub(crate) fn live_lease_holder(
    registry: &AgentRegistry,
    project_id: &str,
) -> Result<Option<String>, WeftonError> {
    let leases = crate::lease_store::lease_store(
        registry._state.clone(),
        Duration::from_millis(crate::lease_store::default_lease_ttl_ms()),
    )?;
    let live = crate::lease_store::live_leader(&leases, project_id, registry._clock.now())?;
    Ok(live.map(|lease| lease.leader_id))
}

pub fn agent_registry(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::agent_registry::AgentRegistry {
    crate::agent_registry::AgentRegistry {
        _state: state,
        _clock: clock,
        _mode_probe: None,
        _probe_inputs: None,
        _services: None,
        _runner: None,
        _probe: None,
    }
}

pub fn spawn_with_lifecycle(
    lifecycle: &crate::agent_lifecycle::AgentLifecycle,
    request: &wefton_feature_ports::agents::SpawnRequest,
    request_id: Option<&str>,
) -> Result<JsonValue, WeftonError> {
    service::spawn_with_lifecycle(lifecycle, request, request_id)
}

impl wefton_feature_ports::agents::AgentService for AgentRegistry {
    fn roster(
        &self,
        project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AgentRosterEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        service::roster(self, project_id)
    }
    fn current_leader(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        service::current_leader(self, project_id)
    }
    fn admitted_work(
        &self,
        project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AdmittedWorkSummary>,
        wefton_foundation::core_error::WeftonError,
    > {
        service::admitted_work(self, project_id)
    }
    fn bindings(
        &self,
        project_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::UsageBinding>,
        wefton_foundation::core_error::WeftonError,
    > {
        service::bindings(self, project_id)
    }
    fn capabilities(
        &self,
        runtime_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        service::capabilities(self, runtime_id)
    }
    fn wait_agent_lock(
        &self,
        request: &wefton_feature_ports::agents::AgentLockRequest,
        wait: std::time::Duration,
    ) -> Result<
        Box<dyn wefton_feature_ports::agents::AgentLockHandle>,
        wefton_foundation::core_error::WeftonError,
    > {
        service::wait_agent_lock(self, request, wait)
    }
    fn get_agent(
        &self,
        agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::get_agent(self, agent_id)
    }
    fn resolve_agent_id(
        &self,
        reference: &str,
        project_id: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        service::resolve_agent_id(self, reference, project_id)
    }
    fn list_agent_rows(
        &self,
        project_id: &str,
        status: Option<&str>,
        role: Option<&str>,
        all: bool,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        service::list_agent_rows(self, project_id, status, role, all)
    }
    fn spawn_agent(
        &self,
        request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::spawn_agent(self, request)
    }
    fn spawn_agent_for_request(
        &self,
        request: &wefton_feature_ports::agents::SpawnRequest,
        request_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        service::spawn_for_request(self, request, request_id)
    }
    fn retire_agent(
        &self,
        request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        service::retire_agent(self, request)
    }
    fn get_agent_refs(
        &self,
        agent_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        service::get_agent_refs(self, agent_id)
    }
    fn inspect_agent(
        &self,
        agent_id: &str,
        limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::inspect_agent(self, agent_id, limit)
    }
    fn leader_status(
        &self,
        project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::leader_status(self, project_id)
    }
    fn transfer_leadership(
        &self,
        project_id: &str,
        actor: &str,
        target_agent_id: &str,
        expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::transfer_leadership(self, project_id, actor, target_agent_id, expected_epoch)
    }
    fn transfer_leadership_as_operator(
        &self,
        project_id: &str,
        actor: &str,
        target_agent_id: &str,
        expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::transfer_leadership_as_operator(
            self,
            project_id,
            actor,
            target_agent_id,
            expected_epoch,
        )
    }
    fn insights_for(
        &self,
        project_id: &str,
        actor: &str,
        since: Option<&str>,
        group_by: &[String],
        min_sample: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::insights_for(self, project_id, actor, since, group_by, min_sample)
    }
    fn say_agent(
        &self,
        request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::say_agent(self, request)
    }
    fn ask_agent(
        &self,
        request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::ask_agent(self, request)
    }
    fn begin_ask(
        &self,
        request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::begin_ask(self, request)
    }
    fn queue_review_request(
        &self,
        project_id: &str,
        task_id: &str,
        reviewer_id: &str,
        message_id: &str,
        actor: &str,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        crate::agent_dispatch::queue_review_run(
            self._state.as_ref(),
            project_id,
            task_id,
            reviewer_id,
            message_id,
            actor,
        )
        .map(|run| run.run_id)
    }
    fn claimed_spawn(
        &self,
        project_id: &str,
        request_id: &str,
        actor: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        spawn_claim::claimed_spawn(self, project_id, request_id, actor)
    }
    fn wait_run(
        &self,
        run_id: &str,
        timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::wait_run(self, run_id, timeout)
    }
    fn agent_runs(
        &self,
        agent: Option<&str>,
        project_id: Option<&str>,
        finalize: Option<&str>,
        actor: Option<&str>,
        force: bool,
        reason: Option<&str>,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        service::agent_runs(self, agent, project_id, finalize, actor, force, reason)
    }
    fn request_status(
        &self,
        project_id: &str,
        request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::request_status(self, project_id, request_message_id)
    }
    fn runner_status(
        &self,
        project_id: &str,
        actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        service::runner_status(self, project_id, actor)
    }
    fn active_worktree_count(
        &self,
        project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        service::active_worktree_count(self, project_id)
    }
}

pub fn construct(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let mut registry = agent_registry(state.state.clone(), execution.clock.clone());
    service::bind_probe(&mut registry, state, execution, services);
    registry._services = Some(services.clone());
    registry._runner = Some(crate::runner_svc::runner_service(
        state.state.clone(),
        execution.backend.clone(),
        services.clone(),
        execution.clock.clone(),
        execution.probe.clone(),
        execution.runner_host.clone(),
        execution.process.clone(),
    ));
    wefton_feature_ports::compose::bind_service(
        services,
        wefton_feature_ports::compose::BoundService::Agents(share(registry)),
    )
}

pub fn get_agent(
    registry: &crate::agent_registry::AgentRegistry,
    agent_id: &str,
) -> Result<crate::agent_registry::AgentRecord, wefton_foundation::core_error::WeftonError> {
    let mut agent = required_agent(registry, agent_id)?;
    if agent.status != AgentStatus::Busy {
        agent.current_turn = None;
    }
    Ok(agent)
}

pub fn resolve_agent_id(
    registry: &crate::agent_registry::AgentRegistry,
    reference: &str,
    project_id: Option<&str>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if reference.is_empty() {
        return Ok(reference.to_string());
    }
    if stored_agent(registry, reference)?.is_some() {
        return Ok(reference.to_string());
    }
    let rows = match registry._state.store().list(AGENTS_COLLECTION, &|_| true) {
        Ok(rows) => rows,
        Err(error) if error.message == "collection requires a different store scope" => {
            project_agent_rows(registry)?
        }
        Err(error) => return Err(error),
    };
    let lower = reference.to_lowercase();
    let mut matching: Vec<&StoredRecord> = Vec::new();
    for row in &rows {
        let Some(JsonValue::String(name)) = row.fields.get("name") else {
            continue;
        };
        if name.to_lowercase() != lower {
            continue;
        }
        let project_ok = match (project_id, row.fields.get("projectId")) {
            (Some(project), Some(JsonValue::String(row_project))) => row_project == project,
            (Some(_), _) => false,
            (None, _) => true,
        };
        if project_ok {
            matching.push(row);
        }
    }
    if matching.len() > 1 {
        let mut names = BTreeMap::new();
        for row in registry
            ._state
            .store()
            .list(PROJECTS_COLLECTION, &|_| true)?
        {
            if let Some(name) = req_string(&row.fields, "name") {
                names.insert(row.id.clone(), name);
            }
        }
        let mut matching_ids = Vec::new();
        let mut project_names = Vec::new();
        for row in &matching {
            let row_project = req_string(&row.fields, "projectId").unwrap_or_default();
            matching_ids.push(JsonValue::String(format!("{row_project}:{}", row.id)));
            match names.get(&row_project) {
                Some(name) => project_names.push(format!("{name} ({row_project})")),
                None => project_names.push(format!("(unknown project) ({row_project})")),
            }
        }
        let projects_detail = project_names
            .iter()
            .map(|item| JsonValue::String(item.clone()))
            .collect();
        return Err(coded_error(
            ErrorCode::InvalidInput,
            format!(
                "the name {reference} is used by agents of more than one project ({}); pass --project <id>, or run: wefton context set --project <id> (reason: name_ambiguous)",
                project_names.join(", ")
            ),
            Some("name_ambiguous"),
            &[
                ("name", JsonValue::String(reference.to_string())),
                ("matchingIds", JsonValue::Array(matching_ids)),
                ("projects", JsonValue::Array(projects_detail)),
            ],
        ));
    }
    Ok(matching
        .first()
        .map_or_else(|| reference.to_string(), |row| row.id.clone()))
}

pub fn list_agents(
    registry: &crate::agent_registry::AgentRegistry,
    project_id: &str,
) -> Result<Vec<crate::agent_registry::AgentRecord>, wefton_foundation::core_error::WeftonError> {
    require_project(registry, project_id)?;
    let mut agents = project_agents(registry, project_id)?;
    agents.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(agents)
}

pub(crate) fn spawn_candidates(
    registry: &AgentRegistry,
    project_id: &str,
) -> Result<Vec<AgentRecord>, WeftonError> {
    require_project(registry, project_id)?;
    let mut agents = project_agents(registry, project_id)?;
    agents.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(agents)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentListFilter {
    pub project_id: String,
    pub status: Option<crate::agent_registry::AgentStatus>,
    pub role: Option<wefton_policy_rules::rbac::AgentRole>,
    pub all: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveSession {
    No,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentListRow {
    pub agent: crate::agent_registry::AgentRecord,
    pub shared_worktree_with: Vec<String>,
    pub warning_reason: Option<String>,
    pub warning: Option<String>,
    pub last_activity_at: Option<std::time::SystemTime>,
    pub active_session: crate::agent_registry::ActiveSession,
    pub project: crate::agent_registry::ProjectRef,
}

pub fn list_agent_rows(
    registry: &crate::agent_registry::AgentRegistry,
    filter: &crate::agent_registry::AgentListFilter,
) -> Result<Vec<crate::agent_registry::AgentListRow>, wefton_foundation::core_error::WeftonError> {
    require_project(registry, &filter.project_id)?;
    let agents = project_agents(registry, &filter.project_id)?;
    let mut keys = BTreeMap::new();
    let mut groups: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for agent in &agents {
        let Some(worktree) = agent.worktree.as_deref() else {
            continue;
        };
        if worktree.is_empty() {
            continue;
        }
        let key = worktree_key(worktree);
        keys.insert(agent.id.clone(), key.clone());
        if agent.status == AgentStatus::Retired {
            continue;
        }
        groups.entry(key).or_default().push((
            agent.id.clone(),
            agent.name.clone().unwrap_or_else(|| agent.id.clone()),
        ));
    }
    let events = registry._state.audit().read_since(0, &mut |_| {})?;
    let mut rows = Vec::new();
    for agent in &agents {
        if let Some(status) = &filter.status
            && &agent.status != status
        {
            continue;
        }
        if let Some(role) = &filter.role
            && &agent.role != role
        {
            continue;
        }
        if !filter.all && is_hidden_auto_review(agent) {
            continue;
        }
        let peers: Vec<String> = match keys.get(&agent.id) {
            Some(key) => groups
                .get(key)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|(peer_id, _)| peer_id != &agent.id)
                .map(|(_, name)| name)
                .collect(),
            None => Vec::new(),
        };
        let (warning_reason, warning) = if peers.is_empty() {
            (None, None)
        } else {
            (
                Some("shared_worktree".to_string()),
                Some(format!(
                    "Shares the worktree with {}. Runtime or Git worktree locks can serialize their work; give each reviewer a separate read-only worktree to avoid contention.",
                    peers.join(", ")
                )),
            )
        };
        rows.push(AgentListRow {
            agent: AgentRecord {
                current_turn: visible_turn(agent),
                ..agent.clone()
            },
            shared_worktree_with: peers,
            warning_reason,
            warning,
            last_activity_at: {
                let audit_time = agent_audit(&events, &filter.project_id, &agent.id)
                    .iter()
                    .map(|event| event.ts)
                    .max();
                let turn_time = visible_turn(agent).and_then(|turn| turn.last_event_at);
                audit_time.max(turn_time)
            },
            active_session: match agent.status {
                AgentStatus::Retired => ActiveSession::No,
                _ => ActiveSession::Unknown,
            },
            project: ProjectRef {
                id: filter.project_id.clone(),
                name: project_name(registry, &filter.project_id),
            },
        });
    }
    rows.sort_by(|left, right| {
        left.agent
            .created_at
            .cmp(&right.agent.created_at)
            .then_with(|| left.agent.id.cmp(&right.agent.id))
    });
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentBrief {
    pub id: String,
    pub name: Option<String>,
    pub role: wefton_policy_rules::rbac::AgentRole,
    pub status: crate::agent_registry::AgentStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageDirection {
    In,
    Out,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentMessage {
    pub id: String,
    pub message_type: wefton_contracts::proto_vocab::MessageType,
    pub delivery_state: wefton_contracts::proto_vocab::DeliveryState,
    pub queued_at: Option<std::time::SystemTime>,
    pub direction: crate::agent_registry::MessageDirection,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecentAudit {
    pub seq: u64,
    pub ts: std::time::SystemTime,
    pub action: String,
    pub actor: String,
    pub scope: wefton_foundation::core_error::JsonValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSessionView {
    pub transport: Option<String>,
    pub plugin_version: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub write_access: Option<wefton_execution_ports::transport::RuntimeWriteAccess>,
    pub cwd: Option<String>,
    pub created_at: Option<std::time::SystemTime>,
    pub updated_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRun {
    pub reason: String,
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentInspect {
    pub agent: crate::agent_registry::AgentRecord,
    pub current_turn: Option<crate::agent_registry::CurrentTurn>,
    pub parent: Option<crate::agent_registry::AgentBrief>,
    pub children: Vec<crate::agent_registry::AgentBrief>,
    pub worktree: Option<String>,
    pub recent_messages: Vec<crate::agent_registry::RecentMessage>,
    pub recent_audit: Vec<crate::agent_registry::RecentAudit>,
    pub inbox_open: u64,
    pub runtime_session: Option<crate::agent_registry::RuntimeSessionView>,
    pub held: Option<crate::agent_registry::HeldRun>,
    pub last_failure: Option<wefton_foundation::core_error::JsonValue>,
}

pub fn inspect_agent(
    registry: &crate::agent_registry::AgentRegistry,
    agent_id: &str,
    limit: u32,
) -> Result<crate::agent_registry::AgentInspect, wefton_foundation::core_error::WeftonError> {
    if !(INSPECT_LIMIT_MIN..=INSPECT_LIMIT_MAX).contains(&limit) {
        return Err(coded_error(
            ErrorCode::InvalidInput,
            "limit must be an integer in [1, 100]".to_string(),
            None,
            &[],
        ));
    }
    let agent = required_agent(registry, agent_id)?;
    let agents = project_agents(registry, &agent.project_id)?;
    let brief = |record: &AgentRecord| AgentBrief {
        id: record.id.clone(),
        name: record.name.clone(),
        role: record.role.clone(),
        status: record.status.clone(),
    };
    let parent = agents
        .iter()
        .find(|record| Some(record.id.as_str()) == agent.parent_agent_id.as_deref())
        .map(brief);
    let mut children: Vec<AgentBrief> = agents
        .iter()
        .filter(|record| record.parent_agent_id.as_deref() == Some(agent.id.as_str()))
        .map(brief)
        .collect();
    children.sort_by(|left, right| left.id.cmp(&right.id));
    let mut messages: Vec<(i128, RecentMessage)> = Vec::new();
    let mut inbox_open: u64 = 0;
    for row in registry
        ._state
        .store()
        .list(MESSAGES_COLLECTION, &|_| true)?
    {
        let fields = &row.fields;
        if !matches!(
            fields.get("project_id"),
            Some(JsonValue::String(project)) if project == &agent.project_id
        ) {
            continue;
        }
        let from = req_string(fields, "from");
        let to = req_string(fields, "to");
        if from.as_deref() != Some(agent.id.as_str()) && to.as_deref() != Some(agent.id.as_str()) {
            continue;
        }
        let (Some(from), Some(to)) = (from, to) else {
            continue;
        };
        let (Some(seq), Some(message_type), Some(delivery_state)) = (
            decode_seq(fields),
            fields.get("type").and_then(decode_message_type),
            fields.get("delivery_state").and_then(decode_delivery_state),
        ) else {
            continue;
        };
        if to == agent.id {
            match delivery_state {
                DeliveryState::Queued | DeliveryState::Routed | DeliveryState::Injected => {
                    inbox_open = inbox_open.saturating_add(1);
                }
                _ => {}
            }
        }
        messages.push((
            seq,
            RecentMessage {
                id: row.id.clone(),
                message_type,
                delivery_state,
                queued_at: match fields.get("queued_at") {
                    Some(JsonValue::String(text)) => parse_iso_time(text),
                    _ => None,
                },
                direction: if to == agent.id {
                    MessageDirection::In
                } else {
                    MessageDirection::Out
                },
                from,
                to,
            },
        ));
    }
    messages.sort_by_key(|left| left.0);
    let recent_messages: Vec<RecentMessage> = messages
        .into_iter()
        .rev()
        .take(limit as usize)
        .map(|(_, message)| message)
        .rev()
        .collect();
    let runtime_session = match registry._state.store().get(SESSIONS_COLLECTION, agent_id)? {
        Some(record) => decode_session(&record),
        None => None,
    };
    let events = registry._state.audit().read_since(0, &mut |_| {})?;
    let recent_audit = agent_audit(&events, &agent.project_id, agent_id)
        .into_iter()
        .rev()
        .take(limit as usize)
        .map(|event| RecentAudit {
            seq: event.seq,
            ts: event.ts,
            action: event.action.clone(),
            actor: event.actor.clone(),
            scope: event.scope.clone(),
        })
        .collect();
    let mut inspected = agent.clone();
    inspected.current_turn = visible_turn(&agent);
    Ok(AgentInspect {
        agent: inspected,
        current_turn: visible_turn(&agent),
        parent,
        children,
        worktree: agent.worktree.clone(),
        recent_messages,
        recent_audit,
        inbox_open,
        runtime_session,
        held: None,
        last_failure: None,
    })
}

pub fn get_agent_refs(
    registry: &crate::agent_registry::AgentRegistry,
    agent_id: &str,
) -> Result<Vec<crate::agent_registry::RefView>, wefton_foundation::core_error::WeftonError> {
    let agent = required_agent(registry, agent_id)?;
    let agents = project_agents(registry, &agent.project_id)?;
    let mut by_id = BTreeMap::new();
    for record in &agents {
        by_id.insert(record.id.clone(), record);
    }
    Ok(agent
        .refs
        .iter()
        .map(|reference| match by_id.get(&reference.agent_id) {
            Some(target) => RefView {
                agent_id: reference.agent_id.clone(),
                alias: reference.alias.clone(),
                name: target.name.clone(),
                worktree: target.worktree.clone(),
                status: Some(target.status.clone()),
            },
            None => RefView {
                agent_id: reference.agent_id.clone(),
                alias: reference.alias.clone(),
                name: None,
                worktree: None,
                status: None,
            },
        })
        .collect())
}

pub fn set_agent_refs(
    registry: &crate::agent_registry::AgentRegistry,
    project_id: &str,
    actor: &str,
    agent_id: &str,
    refs: &[crate::agent_registry::AgentRef],
) -> Result<crate::agent_registry::AgentRecord, wefton_foundation::core_error::WeftonError> {
    require_project(registry, project_id)?;
    authorize_refs(registry, project_id, actor)?;
    let stored =
        stored_agent(registry, agent_id)?.ok_or_else(|| not_in_project(agent_id, project_id))?;
    let agent = decode_agent(&stored).ok_or_else(|| not_in_project(agent_id, project_id))?;
    if agent.project_id != project_id {
        return Err(not_in_project(agent_id, project_id));
    }
    if agent.status == AgentStatus::Retired {
        return Err(coded_error(
            ErrorCode::InvalidTransition,
            "a retired agent takes no references (reason: agent_retired)".to_string(),
            Some("agent_retired"),
            &[("agentId", JsonValue::String(agent.id.clone()))],
        ));
    }
    if refs.len() > REF_LIMIT {
        let value = u64::try_from(refs.len()).unwrap_or(u64::MAX);
        return Err(coded_error(
            ErrorCode::LimitExceeded,
            "an agent has at most 8 references (reason: ref_limit_reached)".to_string(),
            Some("ref_limit_reached"),
            &[
                ("limit", JsonValue::String("refs".to_string())),
                ("value", JsonValue::Number(JsonNumber::Unsigned(value))),
                (
                    "max",
                    JsonValue::Number(JsonNumber::Unsigned(REF_LIMIT as u64)),
                ),
            ],
        ));
    }
    let agents = project_agents(registry, project_id)?;
    let mut by_id = BTreeMap::new();
    for record in &agents {
        by_id.insert(record.id.clone(), record);
    }
    let mut aliases = BTreeSet::new();
    let mut seen_targets = BTreeSet::new();
    let mut stored_refs = Vec::with_capacity(refs.len());
    for reference in refs {
        let alias = check_ref_alias(&reference.alias)?;
        let Some(target) = by_id.get(&reference.agent_id) else {
            return Err(coded_error(
                ErrorCode::NotFound,
                "the referenced agent is not in the project (reason: ref_target_not_found)"
                    .to_string(),
                Some("ref_target_not_found"),
                &[("agentId", JsonValue::String(reference.agent_id.clone()))],
            ));
        };
        if target.status == AgentStatus::Retired {
            return Err(coded_error(
                ErrorCode::InvalidInput,
                "a retired agent cannot be referenced (reason: ref_target_retired)".to_string(),
                Some("ref_target_retired"),
                &[("agentId", JsonValue::String(target.id.clone()))],
            ));
        }
        let target_worktree = target.worktree.clone().unwrap_or_default();
        if target_worktree.is_empty() {
            return Err(coded_error(
                ErrorCode::InvalidInput,
                "the referenced agent has no worktree (reason: ref_target_has_no_worktree)"
                    .to_string(),
                Some("ref_target_has_no_worktree"),
                &[("agentId", JsonValue::String(target.id.clone()))],
            ));
        }
        let self_worktree = agent.worktree.clone().unwrap_or_default();
        if target.id == agent.id
            || (!self_worktree.is_empty()
                && worktree_key(&self_worktree) == worktree_key(&target_worktree))
        {
            return Err(coded_error(
                ErrorCode::InvalidInput,
                "an agent cannot reference itself (reason: ref_self)".to_string(),
                Some("ref_self"),
                &[("agentId", JsonValue::String(target.id.clone()))],
            ));
        }
        if !aliases.insert(alias.to_lowercase()) {
            return Err(coded_error(
                ErrorCode::Conflict,
                format!(
                    "the alias {alias} is already used by another reference of this agent (reason: ref_alias_in_use)"
                ),
                Some("ref_alias_in_use"),
                &[("alias", JsonValue::String(alias.clone()))],
            ));
        }
        if !seen_targets.insert(target.id.clone()) {
            return Err(coded_error(
                ErrorCode::InvalidInput,
                "an agent is referenced once (reason: ref_duplicate)".to_string(),
                Some("ref_duplicate"),
                &[("agentId", JsonValue::String(target.id.clone()))],
            ));
        }
        stored_refs.push(AgentRef {
            agent_id: target.id.clone(),
            alias,
        });
    }
    let mut apply = |current: &mut StoredRecord| {
        let mut next = current.clone();
        next.fields.insert(
            "refs".to_string(),
            JsonValue::Array(
                stored_refs
                    .iter()
                    .map(|reference| {
                        let mut fields = BTreeMap::new();
                        fields.insert(
                            "agentId".to_string(),
                            JsonValue::String(reference.agent_id.clone()),
                        );
                        fields.insert(
                            "alias".to_string(),
                            JsonValue::String(reference.alias.clone()),
                        );
                        JsonValue::Object(fields)
                    })
                    .collect(),
            ),
        );
        Ok(Some(next))
    };
    let options = wefton_state_ports::store::LockOptions {
        timeout: std::time::Duration::from_secs(30),
        stale_after: std::time::Duration::from_secs(10),
    };
    let committed = wefton_state_ports::store::authority_reentry::with_authority_lock(
        registry._state.store(),
        &options,
        || {
            registry._state.store().update(
                AGENTS_COLLECTION,
                agent_id,
                Some(stored.version),
                &mut apply,
            )
        },
    )?;
    decode_agent(&committed.value).ok_or_else(|| not_in_project(agent_id, project_id))
}
